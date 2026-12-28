use crate::services::outbox;
use crate::services::ports::{Forwarder, PortBinding, PrepareRelay};
use crate::transactions::{Prepare, Publisher, TransactionError};
use crate::diag::process_diagnostics::{ProcessDiagnostics, io_error};
use job::DomainTree;
use std::collections::HashMap;
use std::net::{SocketAddr, TcpListener};
use std::process::{Child, Command, ExitStatus, Stdio};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc;
use std::thread;
use std::time::{Duration, Instant};

use parking_lot::{Mutex, MutexGuard, RwLock};
use serde_json::{Value, json};

#[cfg(test)]
use crate::core::protocol::KernelToDomainFrame;
use crate::core::protocol::LogRecord;
use crate::services::events::{Fact, ObjectState};
use crate::router::KernelRouter;

pub mod client;
pub mod config;
pub(crate) mod assembly;
pub(crate) mod job;
#[cfg(target_os = "linux")]
mod linux_guard;
#[cfg(target_os = "linux")]
pub(crate) mod linux_launcher;
#[cfg(test)]
#[path = "../../tests/cases/lifecycle/transaction_cutover.rs"]
mod transaction_cutover;

#[cfg(test)]
type BeforeCutover = Box<dyn FnOnce(&mut ManagedProcess) + Send>;

#[cfg(test)]
#[derive(Default)]
struct CutoverFixture {
    reject_session: bool,
    terminate_relay: Option<SocketAddr>,
    before_publish: Option<BeforeCutover>,
    at_publish: Option<BeforeCutover>,
    before_assembly_commit: Option<BeforeCutover>,
    after_durable_decision: Option<BeforeCutover>,
    reject_publication: bool,
    before_observation: Option<Box<dyn FnOnce() + Send>>,
}

pub(crate) fn configure_process_group(_command: &mut Command) {
    #[cfg(unix)]
    unsafe {
        use std::os::unix::process::CommandExt;
        _command.pre_exec(|| {
            if libc::setsid() == -1 {
                return Err(std::io::Error::last_os_error());
            }
            Ok(())
        });
    }
}

use crate::supervisor::client::DomainPipeClient;
pub use crate::supervisor::config::{
    DomainProcessSpec, DomainUpdateResult, SupervisorError,
};

#[cfg(unix)]
unsafe extern "C" {
    fn fcntl(fd: std::os::raw::c_int, cmd: std::os::raw::c_int, ...) -> std::os::raw::c_int;
}

#[cfg(unix)]
fn nonblocking<T: std::os::fd::AsRawFd>(io: &T) -> std::io::Result<()> {
    #[cfg(target_os = "macos")]
    const NONBLOCK: i32 = 4;
    #[cfg(not(target_os = "macos"))]
    const NONBLOCK: i32 = 2048;
    let fd = io.as_raw_fd();
    let flags = unsafe { fcntl(fd, 3) };
    if flags < 0 || unsafe { fcntl(fd, 4, flags | NONBLOCK) } < 0 {
        Err(std::io::Error::last_os_error())
    } else {
        Ok(())
    }
}
#[cfg(windows)]
fn cancel_worker(handle: &thread::JoinHandle<()>) {
    use std::os::windows::io::AsRawHandle;
    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn CancelSynchronousIo(thread: *mut std::ffi::c_void) -> i32;
    }
    unsafe {
        CancelSynchronousIo(handle.as_raw_handle());
    }
}
fn bind_process_endpoint(path: &str, diagnostics: &ProcessDiagnostics) -> std::io::Result<crate::edge::endpoint::EndpointListener> {
    crate::edge::endpoint::bind(path).inspect_err(|error| diagnostics.record_error("ipc_bind", error, true))
}

/// 在工作线程里接受端点并取出内核侧的一半（`in` 取写端、`out` 取读端）。
/// accept 放在这里而不是 spawn 路径，避免「域没连上」阻塞 supervisor。
///
/// 必须能被 `stop` 打断：域在连接前就退出（例如 stop/restart 立刻 kill）时，
/// 阻塞 accept 会让 `terminate()` 的 `worker.join()` 永远等下去。
/// Unix 用非阻塞 listener 轮询；Windows 仍靠 `cancel_worker` 取消同步 accept。
fn accept_stream(
    mut listener: crate::edge::endpoint::EndpointListener,
    stop: &AtomicBool,
    drain: Option<&AtomicBool>,
) -> std::io::Result<Option<crate::edge::endpoint::EndpointStream>> {
    #[cfg(unix)]
    listener.set_nonblocking(true)?;
    loop {
        if stop.load(Ordering::Acquire) {
            return Ok(None);
        }
        match listener.accept() {
            Ok(stream) => return Ok(Some(stream)),
            #[cfg(windows)]
            Err(error) if error.raw_os_error() == Some(windows_sys::Win32::Foundation::ERROR_OPERATION_ABORTED as i32)
                && drain.is_some_and(|flag| flag.load(Ordering::Acquire)) =>
            {
                return Ok(None);
            }
            Err(error) if error.kind() == std::io::ErrorKind::Interrupted => {}
            Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                if drain.is_some_and(|flag| flag.load(Ordering::Acquire)) {
                    return Ok(None);
                }
                thread::sleep(Duration::from_millis(5));
            }
            Err(error) => return Err(error),
        }
    }
}

fn accept_writer(
    listener: crate::edge::endpoint::EndpointListener,
    stop: &AtomicBool,
) -> std::io::Result<Option<crate::edge::endpoint::EndpointWriter>> {
    let Some(stream) = accept_stream(listener, stop, None)? else {
        return Ok(None);
    };
    let (_reader, writer) = stream.into_split();
    #[cfg(unix)]
    writer.set_nonblocking(true)?;
    Ok(Some(writer))
}

fn accept_reader(
    listener: crate::edge::endpoint::EndpointListener,
    stop: &AtomicBool,
    drain: Option<&AtomicBool>,
) -> std::io::Result<Option<crate::edge::endpoint::EndpointReader>> {
    let Some(stream) = accept_stream(listener, stop, drain)? else {
        return Ok(None);
    };
    let (reader, _writer) = stream.into_split();
    #[cfg(unix)]
    reader.set_nonblocking(true)?;
    Ok(Some(reader))
}

use atelier_sdk::wire;
#[cfg(unix)]
use std::os::fd::AsRawFd as Pollable;
#[cfg(windows)]
use std::marker::Sized as Pollable;

// Retain the stop-check interval, but resume as soon as the socket is ready.
#[cfg(unix)]
fn wait_ready(io: &impl Pollable, events: libc::c_short) -> std::io::Result<()> {
    let mut pfd = libc::pollfd { fd: io.as_raw_fd(), events, revents: 0 };
    // SAFETY: the borrowed descriptor stays open throughout this one-element poll.
    if unsafe { libc::poll(&mut pfd, 1, 5) } < 0 {
        let error = std::io::Error::last_os_error();
        if error.kind() != std::io::ErrorKind::Interrupted { return Err(error); }
    }
    Ok(())
}

struct DomainReader<'a, R> {
    input: R,
    stop: &'a AtomicBool,
    drain: Option<&'a AtomicBool>,
    drained: usize,
}

impl<R: std::io::Read + Pollable> std::io::Read for DomainReader<'_, R> {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        while !self.stop.load(Ordering::Acquire) {
            let result = self.input.read(buf);
            let draining = self.drain.is_some_and(|flag| flag.load(Ordering::Acquire));
            match result {
                Ok(n) => {
                    if draining {
                        self.drained += n;
                        if self.drained > FAILURE_DRAIN_BYTES {
                            return Err(std::io::Error::other("IPC failure drain exceeds limit"));
                        }
                    }
                    return Ok(n);
                }
                Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                    if draining {
                        return Err(std::io::Error::other("domain transport ended after draining buffered frames"));
                    }
                    #[cfg(unix)]
                    wait_ready(&self.input, libc::POLLIN)?;
                    #[cfg(windows)]
                    thread::sleep(Duration::from_millis(5));
                }
                Err(e) => return Err(e),
            }
        }
        Ok(0)
    }
}

pub(crate) fn pump_frames(
    input: impl std::io::Read + Pollable,
    stop: &AtomicBool,
    drain: Option<&AtomicBool>,
    mut handle: impl FnMut(wire::Parts) -> std::io::Result<()>,
) -> std::io::Result<()> {
    let mut reader = DomainReader { input, stop, drain, drained: 0 };
    while let Some(parts) = wire::read(&mut reader)? {
        handle(parts)?;
    }
    Ok(())
}

const MAX_DIAGNOSTIC_LINE: usize = 16 * 1024 * 1024;
const FAILURE_DRAIN_BYTES: usize = 16 * 1024 * 1024;

/// Only stdout/stderr use lossy, bounded line decoding.
fn pump_lines_lossy(
    mut input: impl std::io::Read,
    stop: &AtomicBool,
    mut line: impl FnMut(&str),
) -> std::io::Result<()> {
    let mut bytes = Vec::new();
    let mut chunk = [0u8; 8192];
    while !stop.load(Ordering::Acquire) {
        match input.read(&mut chunk) {
            Ok(0) => {
                if !bytes.is_empty() {
                    line(&String::from_utf8_lossy(&bytes));
                }
                return Ok(());
            }
            Ok(n) => {
                for part in chunk[..n].split_inclusive(|b| *b == b'\n') {
                    if bytes.len() + part.len() > MAX_DIAGNOSTIC_LINE {
                        return Err(std::io::Error::new(
                            std::io::ErrorKind::InvalidData,
                            "IPC/diagnostic frame exceeds limit",
                        ));
                    }
                    bytes.extend_from_slice(part);
                    if bytes.last() == Some(&b'\n') {
                        let text = String::from_utf8_lossy(&bytes);
                        line(&text);
                        bytes.clear();
                    }
                }
            }
            Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                thread::sleep(Duration::from_millis(5))
            }
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => {}
            Err(e) => return Err(e),
        }
    }
    Ok(())
}
fn write_frame<W: std::io::Write + Pollable>(
    output: &mut W,
    frame: &crate::core::packet::Packet,
    stop: &AtomicBool,
) -> std::io::Result<()> {
    let prefix = wire::header(frame.envelope.len(), frame.body().len());
    for bytes in [&prefix[..], frame.envelope.as_bytes(), frame.body().as_bytes()] {
        write_section(output, bytes, stop)?;
    }
    output.flush()
}

fn write_section(output: &mut (impl std::io::Write + Pollable), bytes: &[u8], stop: &AtomicBool) -> std::io::Result<()> {
    let mut offset = 0;
    while offset < bytes.len() {
        if stop.load(Ordering::Acquire) {
            return Err(std::io::Error::new(
                std::io::ErrorKind::Interrupted,
                "process stopping",
            ));
        }
        match output.write(&bytes[offset..]) {
            Ok(0) => {
                return Err(std::io::Error::new(
                    std::io::ErrorKind::WriteZero,
                    "closed domain pipe",
                ));
            }
            Ok(n) => offset += n,
            Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                #[cfg(unix)]
                wait_ready(output, libc::POLLOUT)?;
                #[cfg(windows)]
                thread::sleep(Duration::from_millis(5))
            }
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => {}
            Err(e) => return Err(e),
        }
    }
    Ok(())
}
/// One owner for Child and all its workers. Workers never hold this owner or Child.
struct ManagedProcess {
    instance_id: u64,
    pid: u32,
    child: Option<Child>,
    /// 整棵进程树的边界。孙进程不会随 `Child::kill` 消失，也不会松开继承的输出管道。
    tree: DomainTree,
    diagnostics: Arc<ProcessDiagnostics>,
    #[cfg(test)]
    wait_failure: Option<std::io::Error>,
    exit_status: Option<std::process::ExitStatus>,
    cleanup_requested: Option<Arc<ProcessDiagnostics>>,
    stop: Arc<AtomicBool>,
    drain: Arc<AtomicBool>,
    output: crate::services::outbox::PipeSender,
    workers: Vec<thread::JoinHandle<()>>,
    output_workers: Vec<thread::JoinHandle<()>>,
    output_stop: Arc<AtomicBool>,
    app_ready: Arc<AtomicBool>,
    pending_assembly: Option<(DomainProcessSpec, bool)>,
    bindings: Vec<(Arc<Forwarder>, SocketAddr)>,
    ingress_active: bool,
}

struct ExitObservation {
    child: Option<std::io::Result<Option<ExitStatus>>>,
    output_failure: Option<String>,
    tx_finished: bool,
    rx_finished: bool,
}

impl ExitObservation {
    fn should_drain(&self) -> bool {
        !matches!(self.child, Some(Ok(None))) || self.tx_finished || self.output_failure.is_some()
    }
}

impl ManagedProcess {
    fn exited(&mut self) -> bool {
        let exit = self.poll_exit();
        self.apply_exit(exit)
    }

    fn poll_exit(&mut self) -> ExitObservation {
        ExitObservation {
            child: self.poll_child(),
            output_failure: self.output.failure(),
            tx_finished: self.workers.first().is_some_and(|w| w.is_finished()),
            rx_finished: self.workers.get(1).is_some_and(|w| w.is_finished()),
        }
    }

    fn apply_exit(&mut self, exit: ExitObservation) -> bool {
        // Process exit and writer failure are not proof that the receive pipe is empty.
        // Let its sole reader consume buffered frames before revoking this generation.
        let should_drain = exit.should_drain();
        self.observe_child(exit.child);
        if let Some(reason) = &exit.output_failure {
            self.diagnostics
                .record_once("outbox", json!({"message":reason}), true);
        }
        if should_drain {
            self.drain.store(true, Ordering::Release);
        }
        // The startup can fail before connecting its reader. No buffered
        // frames can drain through a listener that is still waiting for it.
        #[cfg(windows)]
        if self.exit_status.is_some() && self.pending_assembly.is_some() && !self.diagnostics.rx_connected()
            && let Some(worker) = self.workers.get(1)
        {
            cancel_worker(worker);
        }
        exit.rx_finished || self.workers.get(1).is_some_and(|w| w.is_finished())
    }

    fn observe_exit(&mut self) -> bool {
        let child = self.poll_child();
        self.observe_child(child)
    }

    fn poll_child(&mut self) -> Option<std::io::Result<Option<ExitStatus>>> {
        if let Some(status) = self.exit_status {
            return Some(Ok(Some(status)));
        }
        self.child.as_mut().map(|child| child.try_wait())
    }

    fn observe_child(&mut self, child: Option<std::io::Result<Option<ExitStatus>>>) -> bool {
        if self.exit_status.is_some() {
            return true;
        }
        #[cfg(target_os = "linux")]
        if let Some(failure) = self.tree.guard_failure() {
            self.diagnostics.record("process_group_guard", failure, true);
        }
        match child {
            Some(Ok(Some(status))) => {
                #[cfg(target_os = "linux")]
                self.tree.release();
                self.exit_status = Some(status);
                if let Some(cleanup) = &self.cleanup_requested {
                    cleanup.exit(status, true);
                } else {
                    self.diagnostics.exit(status, false);
                }
                true
            }
            Some(Ok(None)) => false,
            Some(Err(error)) => {
                #[cfg(target_os = "linux")]
                self.tree.release();
                self.diagnostics
                    .record_once("child_poll", io_error(&error), true);
                true
            }
            None => true,
        }
    }

    fn terminate(&mut self) -> Option<std::io::Error> {
        self.terminate_for(None)
    }

    fn terminate_for(&mut self, attempt: Option<&Arc<ProcessDiagnostics>>) -> Option<std::io::Error> {
        let mut wait_error = None;
        // Observe natural exit before any administrative kill; cleanup is not the cause.
        self.observe_exit();
        // 端点断开与进程退出不同步：域关闭端点后立刻 exit 时，上面这一次 `try_wait`
        // 可能扑空，紧接着的 kill 就会把原始退出码顶成"被清理"。端点已断开（drain）
        // 时给一个很短的窗口让子进程公布自己的退出码，避免诊断丢失真实死因。
        if self.exit_status.is_none() && self.drain.load(Ordering::Acquire) {
            let deadline = Instant::now() + std::time::Duration::from_millis(50);
            while self.exit_status.is_none() && Instant::now() < deadline {
                std::thread::sleep(std::time::Duration::from_millis(2));
                self.observe_exit();
            }
        }
        self.stop.store(true, Ordering::Release);
        self.output.close();
        #[cfg(windows)]
        for worker in &self.workers {
            cancel_worker(worker);
        }
        let diagnostics = attempt.unwrap_or(&self.diagnostics);
        if let Some(child) = self.child.as_mut() {
            let cleanup = self.exit_status.is_none();
            if cleanup {
                self.cleanup_requested.get_or_insert_with(|| diagnostics.clone());
                diagnostics
                    .record("cleanup_requested", json!({"action":"terminate_tree"}), false);
                // 先拆整棵树：孙进程继承着 stdout/stderr 写端，只杀直系子进程的话
                // 下面的 worker.join() 会永远等不到 EOF，停了域却停不下来。
                if let Err(error) = self.tree.terminate() {
                    diagnostics.record_error("tree_terminate", &error, false);
                }
                #[cfg(not(target_os = "linux"))]
                if let Err(error) = child.kill() {
                    diagnostics
                        .record("child_kill", io_error(&error), false);
                }
            }
            loop {
                #[cfg(test)]
                let result = self.wait_failure.take().map_or_else(|| child.wait(), Err);
                #[cfg(not(test))]
                let result = child.wait();
                match result {
                    Ok(status) => {
                        self.exit_status = Some(status);
                        if cleanup && let Some(owner) = &self.cleanup_requested {
                            owner.exit(status, true);
                        }
                        self.child = None;
                        #[cfg(windows)]
                        self.tree.release();
                        break;
                    }
                    Err(error) if error.kind() == std::io::ErrorKind::Interrupted => continue,
                    Err(error) => {
                        diagnostics
                            .record_error("child_wait", &error, attempt.is_some());
                        wait_error = Some(error);
                        break; // Preserve ownership for the supervisor's next cleanup attempt.
                    }
                }
            }
        }
        for worker in self.workers.drain(..) {
            if let Some(message) = join_worker_bounded(worker, self.pid) {
                diagnostics
                    .record("worker_join", json!({"message": message}), false);
            }
        }
        // Log readers reach EOF after the child/tree exits. They do not share the
        // transport stop signal, which would discard output already in their pipes.
        for worker in self.output_workers.drain(..) {
            if let Some(message) = join_worker_bounded(worker, self.pid) {
                self.output_stop.store(true, Ordering::Release);
                diagnostics.record("worker_join", json!({"message": message}), false);
            }
        }
        wait_error
    }
}
/// 有界 join：进程树拆掉后管道理应很快 EOF，但万一还有别处继承的句柄，
/// 也不允许把「停域」永久卡死——超时只记录，线程留到句柄关闭时自然结束。
fn join_worker_bounded(worker: thread::JoinHandle<()>, pid: u32) -> Option<&'static str> {
    let (done, wait) = mpsc::channel();
    let _ = thread::Builder::new()
        .name(format!("kernel-join-{pid}"))
        .spawn(move || {
            let panicked = worker.join().is_err();
            let _ = done.send(panicked);
        });
    match wait.recv_timeout(Duration::from_secs(5)) {
        Ok(true) => Some("worker panicked"),
        Ok(false) => None,
        Err(_) => Some("worker did not finish after tree termination"),
    }
}

impl Drop for ManagedProcess {
    fn drop(&mut self) {
        self.terminate();
    }
}
pub(crate) struct DomainState {
    spec: DomainProcessSpec,
    assembled: bool,
    assembly_blocked: bool,
    assembly_operation: Option<uuid::Uuid>,
    process: Option<ManagedProcess>,
    forwarders: HashMap<String, (PortBinding, Arc<Forwarder>)>,
    retiring: Vec<RetiringProcess>,
    // Ownership moves out during cleanup, but PID visibility must survive until wait/join.
    cleanup_pid: Option<u32>,
    stopped: bool,
    restart_count: u32,
    last_spawn: Option<Instant>,
    restart_at: Option<Instant>,
}
impl DomainState {
    pub(crate) fn operation_id(&self) -> Option<uuid::Uuid> {
        self.process.as_ref().map(|process| process.diagnostics.id).or(self.assembly_operation)
    }

    fn take_for_cleanup(&mut self) -> Option<ManagedProcess> {
        let process = self.process.take()?;
        self.cleanup_pid = Some(process.pid);
        Some(process)
    }

    pub(crate) fn pid(&self) -> Option<u32> {
        self.process.as_ref().map(|p| p.pid).or(self.cleanup_pid)
    }

    pub(crate) fn spec(&self) -> &DomainProcessSpec {
        &self.spec
    }

    pub(crate) fn restart_count(&self) -> u32 {
        self.restart_count
    }

    pub(crate) fn stopped(&self) -> bool {
        self.stopped
    }

    pub(crate) fn active_managed_ports(&self, instance_id: u64) -> Vec<Value> {
        let Some(process) = self.process.as_ref().filter(|process| {
            !self.stopped && process.instance_id == instance_id
        }) else {
            return Vec::new();
        };
        // launch stores bindings in the order of the installed spec.
        self.spec.ports.iter().zip(&process.bindings)
            .filter(|(_, (relay, backend))| process.ingress_active || relay.forwards_to(*backend))
            .map(|(binding, (_, backend))| managed_port(binding, *backend))
            .collect()
    }

    pub(crate) fn port_event_snapshot(&self, domain: &str, instance: u64) -> Vec<ObjectState> {
        self.active_managed_ports(instance)
            .into_iter()
            .map(|port| port_event_object(domain, instance, port))
            .collect()
    }
}

fn managed_port(binding: &PortBinding, backend: std::net::SocketAddr) -> Value {
    json!({"name": binding.name, "service_listen": binding.listen, "internal_bind": backend})
}

fn port_event_object(domain: &str, instance: u64, mut port: Value) -> ObjectState {
    let id = json!({"domain_id": domain, "name": port["name"]});
    port["instance_id"] = json!(instance);
    ObjectState { object_type: "port_binding", id, state: port }
}

struct DomainControl {
    operation: Mutex<Option<Publisher>>,
    state: Mutex<DomainState>,
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) enum DetachOutcome {
    UnknownDomain,
    CleanupIncomplete,
    AssemblyPersistenceFailed,
    AssemblyOutcomeUnknown,
    Detached { was_running: bool },
}

struct RetiringProcess {
    process: ManagedProcess,
    diagnostics: Arc<ProcessDiagnostics>,
    deadline: Instant,
}
struct DomainSupervisorInner {
    #[cfg(test)]
    cutover_fixture: Mutex<Option<CutoverFixture>>,
    #[cfg(target_os = "linux")]
    launcher: linux_launcher::DomainLauncher,
    files_root: Option<std::path::PathBuf>,
    assembly: Option<assembly::AssemblyStore>,
    router: Arc<KernelRouter>,
    domains: RwLock<HashMap<String, Arc<DomainControl>>>,
    shutdown: Arc<AtomicBool>,
}
impl DomainSupervisorInner {
    fn control(&self, id: &str) -> Option<Arc<DomainControl>> {
        self.domains.read().get(id).cloned()
    }
    fn is_current(&self, id: &str, control: &Arc<DomainControl>) -> bool {
        self.domains
            .read()
            .get(id)
            .is_some_and(|registered| Arc::ptr_eq(registered, control))
    }
    fn lock_operation<'a>(
        &self,
        id: &str,
        control: &'a Arc<DomainControl>,
    ) -> Option<MutexGuard<'a, Option<Publisher>>> {
        let operation = control.operation.lock();
        self.is_current(id, control).then_some(operation)
    }
    fn validate_spec(spec: &DomainProcessSpec) -> Result<(), SupervisorError> {
        spec.validate()
            .map_err(|reason| SupervisorError::ConfigValidationFailed {
                path: "dynamic process specification".into(),
                reason,
            })
    }
    fn ensure(&self, spec: &DomainProcessSpec) -> Result<Arc<DomainControl>, SupervisorError> {
        Self::validate_spec(spec)?;
        Ok(self.ensure_control(spec))
    }

    fn ensure_control(&self, spec: &DomainProcessSpec) -> Arc<DomainControl> {
        let mut domains = self.domains.write();
        domains
            .entry(spec.domain_id.clone())
            .or_insert_with(|| {
                Arc::new(DomainControl {
                    operation: Mutex::new(None),
                    state: Mutex::new(DomainState {
                        spec: spec.clone(),
                        assembled: false,
                        assembly_blocked: false,
                        assembly_operation: None,
                        process: None,
                        forwarders: HashMap::new(),
                        retiring: Vec::new(),
                        cleanup_pid: None,
                        stopped: false,
                        restart_count: 0,
                        last_spawn: None,
                        restart_at: None,
                    }),
                })
            })
            .clone()
    }
    /// 命名端点版 spawn：两条单向管道，`in`（内核→域，域只读）、`out`（域→内核，域只写）。
    /// 单向管道避免 Windows 上「同一句柄并发阻塞读 + 写」的串行化死锁。
    fn spawn_child_endpoint(
        &self,
        domain_id: &str,
        spec: &DomainProcessSpec,
        diagnostics: &ProcessDiagnostics,
    ) -> Result<
        (
            Child,
            DomainTree,
            crate::edge::endpoint::EndpointListener,
            crate::edge::endpoint::EndpointListener,
        ),
        SupervisorError,
    > {
        let nonce = uuid::Uuid::new_v4().simple().to_string();
        let nonce = &nonce[..8];
        let in_path = crate::edge::endpoint::endpoint_path(domain_id, &format!("{nonce}-in"));
        let out_path = crate::edge::endpoint::endpoint_path(domain_id, &format!("{nonce}-out"));
        let bind = |path| bind_process_endpoint(path, diagnostics).map_err(|source| {
            SupervisorError::SpawnFailed { domain: domain_id.to_string(), source }
        });
        let in_listener = bind(&in_path)?;
        let out_listener = bind(&out_path)?;

        let configure_cmd = |cmd: &mut Command| {
            cmd.args(&spec.args)
                .env_remove("ATELIER_PORT_BINDINGS")
                .env_remove("ATELIER_MANAGED_READY")
                .envs(&spec.env)
                .env_remove("ATELIER_IPC_READ_FD")
                .env_remove("ATELIER_IPC_WRITE_FD")
                .env_remove("ATELIER_IPC_HANDLE_MODE")
                .env_remove("ATELIER_IPC_PIPE")
                .env("ATELIER_IPC_IN", &in_path)
                .env("ATELIER_IPC_OUT", &out_path)
                // 域进程的 stdout/stderr 在这里被重定向成管道。Windows 上 Python
                // 重定向时会退回 ANSI（GBK），中文日志就成了非法 UTF-8——以前直接
                // 丢掉整行（`invalid utf-8 sequence`），异常原因凭空消失。
                // 强制子进程日志走 UTF-8；真机没设过这个变量的域不受影响（默认行为不变）。
                .env("PYTHONIOENCODING", "utf-8")
                .stdin(Stdio::null())
                .stdout(Stdio::piped())
                .stderr(Stdio::piped());
            if let Some(root) = self.files_root.as_ref() {
                let domain_root = root.join(&spec.domain_id);
                let _ = std::fs::create_dir_all(&domain_root);
                cmd.env("ATELIER_FILES_ROOT", domain_root.to_string_lossy().to_string());
            }
            if let Some(dir) = &spec.working_dir {
                cmd.current_dir(dir);
            }
            configure_process_group(cmd);
        };

        let command_str = if cfg!(windows) && spec.command == "python3" {
            "python"
        } else {
            &spec.command
        };
        let mut cmd = Command::new(command_str);
        configure_cmd(&mut cmd);
        #[cfg(target_os = "linux")]
        let spawned = self.launcher.spawn(cmd);
        #[cfg(not(target_os = "linux"))]
        let spawned = cmd.spawn().map(|child| {
            let tree = DomainTree::attach(&child, spec.windows_job);
            (child, tree)
        });
        let (child, tree) = spawned.map_err(|source| {
            diagnostics.record_error("process_spawn", &source, true);
            SupervisorError::SpawnFailed {
                domain: domain_id.to_string(),
                source,
            }
        })?;

        // 端点接受下沉到工作线程：spawn 只做生命周期挂接，不等域连上来。
        // 这样「域启动慢」和「域根本不连」都不会阻塞 supervisor。
        Ok((child, tree, in_listener, out_listener))
    }

    fn launch(
        &self,
        control: &DomainControl,
        spec: &DomainProcessSpec,
        candidate: bool,
        diagnostics: &Arc<ProcessDiagnostics>,
    ) -> Result<ManagedProcess, SupervisorError> {
        self.launch_process(control, spec, candidate, false, diagnostics)
    }

    fn launch_process(
        &self,
        control: &DomainControl,
        spec: &DomainProcessSpec,
        candidate: bool,
        notify_assembly: bool,
        diagnostics: &Arc<ProcessDiagnostics>,
    ) -> Result<ManagedProcess, SupervisorError> {
        let id = &spec.domain_id;

        let mut child_spec = spec.clone();
        child_spec.env.remove("ATELIER_PORT_BINDINGS");
        child_spec.env.remove("ATELIER_MANAGED_READY");
        let mut bindings = Vec::new();
        let mut endpoints = serde_json::Map::new();
        for binding in &spec.ports {
            let existing = control.state.lock().forwarders.get(&binding.name).cloned();
            let relay = if let Some((existing, relay)) = existing {
                if &existing != binding {
                    return Err(SupervisorError::UpdateValidationFailed { domain:id.clone(), reason:"changing an existing public binding requires a separate binding migration".into() });
                }
                relay
            } else {
                let relay = Forwarder::spawn(binding.listen).map_err(|source| {
                    SupervisorError::SpawnFailed {
                        domain: id.clone(),
                        source,
                    }
                })?;
                control
                    .state
                    .lock()
                    .forwarders
                    .insert(binding.name.clone(), (binding.clone(), relay.clone()));
                relay
            };
            let reservation = TcpListener::bind("127.0.0.1:0").map_err(|source| {
                SupervisorError::SpawnFailed {
                    domain: id.clone(),
                    source,
                }
            })?;
            let address =
                reservation
                    .local_addr()
                    .map_err(|source| SupervisorError::SpawnFailed {
                        domain: id.clone(),
                        source,
                    })?;
            endpoints.insert(
                binding.name.clone(),
                json!({"host":address.ip().to_string(),"port":address.port()}),
            );
            bindings.push((relay, address));
            drop(reservation);
        }
        if !bindings.is_empty() {
            child_spec.env.insert(
                "ATELIER_PORT_BINDINGS".into(),
                serde_json::Value::Object(endpoints).to_string(),
            );
        }
        if candidate || !bindings.is_empty() {
            child_spec
                .env
                .insert("ATELIER_MANAGED_READY".into(), "1".into());
        }
        let (mut child, tree, in_listener, out_listener) =
            self.spawn_child_endpoint(id, &child_spec, diagnostics)?;
        let pid = child.id();
        let stdout = child.stdout.take();
        let stderr = child.stderr.take();
        let (sender, inbox) =
            outbox::hosted_channel(self.router.ledger());
        sender.set_process_diagnostics(diagnostics);
        let generation = if candidate {
            self.router.attach_candidate_pipe(id, sender.clone())
        } else {
            self.router.attach_domain_pipe(id, sender.clone())
        };
        diagnostics.bind(pid, generation);
        let mut process = ManagedProcess {
            instance_id: generation,
            pid,
            child: Some(child),
            tree,
            diagnostics: diagnostics.clone(),
            #[cfg(test)]
            wait_failure: None,
            exit_status: None,
            cleanup_requested: None,
            stop: Arc::new(AtomicBool::new(false)),
            drain: Arc::new(AtomicBool::new(false)),
            output: sender,
            workers: Vec::new(),
            output_workers: Vec::new(),
            output_stop: Arc::new(AtomicBool::new(false)),
            app_ready: Arc::new(AtomicBool::new(false)),
            pending_assembly: None,
            bindings,
            ingress_active: false,
        };
        let result = (|| -> std::io::Result<()> {
            #[cfg(unix)]
            {
                if let Some(io) = &stdout {
                    nonblocking(io)?;
                }
                if let Some(io) = &stderr {
                    nonblocking(io)?;
                }
            }
            let stop = process.stop.clone();
            let drain = process.drain.clone();
            let diagnostics = process.diagnostics.clone();
            let output = process.output.clone();
            let delivery_router = Arc::downgrade(&self.router);
            process.workers.push(
                thread::Builder::new()
                    .name(format!("kernel-tx-{id}-{generation}"))
                    .spawn(move || {
                        let mut tx = match accept_writer(in_listener, &stop) {
                            Ok(Some(writer)) => writer,
                            Ok(None) => return,
                            Err(error) => {
                                if !stop.load(Ordering::Acquire) {
                                    diagnostics.record("tx_accept", io_error(&error), true);
                                }
                                drain.store(true, Ordering::Release);
                                return;
                            }
                        };
                        diagnostics.connected(true);
                        while !stop.load(Ordering::Acquire) {
                            match inbox.recv_packet(Duration::from_millis(50)) {
                                Ok(frame) => {
                                    let send = delivery_router.upgrade()
                                        .is_some_and(|router| router.delivery_is_live(&frame.frame));
                                    if send && let Err(error) = write_frame(&mut tx, &frame, &stop) {
                                        if !stop.load(Ordering::Acquire) {
                                            diagnostics.record("tx_write", io_error(&error), true);
                                        }
                                        break;
                                    }
                                    if let Err(error) = inbox.acknowledge() {
                                        diagnostics.record("tx_acknowledge", json!({"message":error.0}), true);
                                        break;
                                    }
                                }
                                Err(mpsc::RecvTimeoutError::Timeout) => continue,
                                Err(_) => {
                                    if !stop.load(Ordering::Acquire) {
                                        diagnostics.record_once("outbox", json!({"message":output.failure().unwrap_or_else(|| "output queue disconnected".into())}), true);
                                    }
                                    break;
                                }
                            }
                        }
                        if !stop.load(Ordering::Acquire) {
                            drain.store(true, Ordering::Release);
                        }
                    })?,
            );
            let diagnostics = process.diagnostics.clone();
            let weak = Arc::downgrade(&self.router);
            let stop = process.stop.clone();
            let domain = id.clone();
            let drain = process.drain.clone();
            let app_ready = process.app_ready.clone();
            let schedule_assembly = Arc::new({
                let weak = weak.clone();
                let app_ready = app_ready.clone();
                let drain = drain.clone();
                let diagnostics = diagnostics.clone();
                let domain = domain.clone();
                let scheduled = AtomicBool::new(false);
                move || {
                    if !notify_assembly || !app_ready.load(Ordering::Acquire) {
                        return;
                    }
                    let Some(router) = weak.upgrade() else { return };
                    if !router.is_candidate_ready(&domain, generation) || scheduled.swap(true, Ordering::AcqRel) {
                        return;
                    }
                    let owner = weak.clone();
                    let domain = domain.clone();
                    if let Err(error) = router.spawn_lifecycle(move || {
                        if let Some(supervisor) = owner.upgrade().and_then(|router| router.supervisor()) {
                            supervisor.finish_pending_assembly(&domain, generation);
                        }
                    }) {
                        diagnostics.record_error("assembly_worker", &error, true);
                        drain.store(true, Ordering::Release);
                    }
                }
            });
            if notify_assembly {
                self.router.on_candidate_registered(id, generation, schedule_assembly.clone());
            }
            process.workers.push(
                thread::Builder::new()
                    .name(format!("kernel-rx-{id}-{generation}"))
                    .spawn(move || {
                        let rx = match accept_reader(out_listener, &stop, notify_assembly.then_some(drain.as_ref())) {
                            Ok(Some(reader)) => reader,
                            Ok(None) => return,
                            Err(error) => {
                                if !stop.load(Ordering::Acquire) {
                                    diagnostics.record("rx_accept", io_error(&error), true);
                                }
                                drain.store(true, Ordering::Release);
                                return;
                            }
                        };
                        diagnostics.connected(false);
                        let result = pump_frames(rx, &stop, Some(&drain), |parts| {
                            let size = parts.envelope.len();
                            let (frame, payload) = crate::core::packet::inbound(parts)?;
                            if let crate::DomainToKernelFrame::Ready { ref error, ref storage_associations } = frame {
                                if size >= 8192 && (storage_associations.as_ref().is_none()
                                    || error.as_deref().is_some()) {
                                    return Ok(());
                                }
                                if let Some(error)=error.as_deref() {
                                    diagnostics.record("application_startup",json!({"message":error}),true);
                                    drain.store(true,Ordering::Release);
                                } else if !app_ready.load(Ordering::Acquire) {
                                    let declaration = if size <= 256 * 1024 {
                                        storage_associations.as_ref()
                                    } else {
                                        Some(&Value::Bool(false))
                                    };
                                    let has_declaration = declaration.is_some();
                                    if !has_declaration {
                                        app_ready.store(true, Ordering::Release);
                                        // A managed handoff treats an empty candidate slot as omission.
                                        if candidate && declaration.is_none() {
                                            schedule_assembly();
                                            return Ok(());
                                        }
                                    }
                                    let Some(router) = weak.upgrade() else {
                                        app_ready.store(true, Ordering::Release);
                                        return Ok(());
                                    };
                                    let prepared = router.stage_association_declaration(&domain, generation, declaration);
                                    if has_declaration {
                                        app_ready.store(true, Ordering::Release);
                                    }
                                    if let Some(prepared) = prepared {
                                        let weak = Arc::downgrade(&router);
                                        let owner = domain.clone();
                                        let attempt = prepared.clone();
                                        if thread::Builder::new().name(format!("kernel-bindings-{domain}-{generation}"))
                                            .spawn(move || {
                                                if let Some(router) = weak.upgrade() {
                                                    router.confirm_association_declaration(&owner, generation, &attempt);
                                                }
                                            }).is_err() {
                                            prepared.confirm();
                                            router.association_worker_failed(&domain, generation);
                                        }
                                    }
                                    schedule_assembly();
                                }
                            } else if let Some(router) = weak.upgrade() {
                                router.handle_packet_for_instance(&domain, generation, frame, payload);
                            }
                            Ok(())
                        });
                        if !stop.load(Ordering::Acquire) {
                            drain.store(true, Ordering::Release);
                            // Only the synthesized drain marker is secondary; retain real
                            // read/decoding errors even when a concurrent drain has begun.
                            let draining = matches!(&result, Err(error) if error.to_string() == "domain transport ended after draining buffered frames");
                            let details = match &result {
                                Ok(()) => json!({"eof":true,"draining":draining}),
                                Err(error) => io_error(error),
                            };
                            diagnostics.record(
                                if draining { "rx_drain" } else { "rx_read" },
                                details,
                                !draining,
                            );
                            if let Some(router) = weak.upgrade() {
                                router.mark_domain_faulted_for_instance(
                                    &domain,
                                    Some(generation),
                                    &format!("domain IPC closed: {result:?}"),
                                );
                            }
                        }
                    })?,
            );
            for (label, input) in [
                (
                    "stdout",
                    stdout.map(|s| Box::new(s) as Box<dyn std::io::Read + Send>),
                ),
                (
                    "stderr",
                    stderr.map(|s| Box::new(s) as Box<dyn std::io::Read + Send>),
                ),
            ] {
                if let Some(input) = input {
                    let weak = Arc::downgrade(&self.router);
                    let stop = process.output_stop.clone();
                    let domain = id.clone();
                    let diagnostics = process.diagnostics.clone();
                    process.output_workers.push(
                        thread::Builder::new()
                            .name(format!("kernel-{label}-{id}-{generation}"))
                            .spawn(move || {
                                let result = pump_lines_lossy(input, &stop, |text| {
                                    let text = text.trim_end();

                                    if let Some(router) = weak.upgrade() {
                                        router.logger().reinject_from(
                                            LogRecord {
                                                source_domain: Some(domain.clone()),
                                                component: domain.clone(),
                                                layer: "SUBPROCESS".into(),
                                                level: if label == "stderr" {
                                                    "WARNING"
                                                } else {
                                                    "INFO"
                                                }
                                                .into(),
                                                message: text.into(),
                                                lifecycle: Some(diagnostics.lifecycle(label)),
                                                ..LogRecord::default()
                                            },
                                            Some(generation),
                                        );
                                    }
                                });
                                if let Err(error) = result {
                                    if !stop.load(Ordering::Acquire) {
                                        diagnostics.record(
                                            if label == "stderr" {
                                                "stderr_read"
                                            } else {
                                                "stdout_read"
                                            },
                                            io_error(&error),
                                            false,
                                        );
                                    }
                                }
                            })?,
                    );
                }
            }
            Ok(())
        })();
        if let Err(source) = result {
            diagnostics.record_error("worker_start", &source, true);
            if candidate {
                self.router.abort_candidate(id, generation);
            } else {
                self.router.mark_domain_faulted_for_instance(
                    id,
                    Some(generation),
                    "cannot start domain workers",
                );
            }
            return Err(SupervisorError::SpawnFailed {
                domain: id.clone(),
                source,
            });
        }
        diagnostics.record("process_spawned", json!({}), false);
        Ok(process)
    }
    fn stop_owned(
        &self,
        id: &str,
        control: &DomainControl,
        mut process: ManagedProcess,
        reason: &str,
        operation: Option<&ProcessDiagnostics>,
    ) -> bool {
        let attempt = operation.map(|op| op.for_process(process.pid, process.instance_id));
        let pending = process.pending_assembly.take();
        if pending.is_some() {
            self.router.abort_candidate(id, process.instance_id);
        }
        for (relay, _) in &process.bindings {
            if let Err(error) = relay.switch(None) {
                attempt.as_ref().unwrap_or(&process.diagnostics)
                    .record_error("ingress_cleanup", &error, false);
            }
        }
        if control.state.lock().stopped {
            self.router
                .mark_domain_stopped_for_instance(id, pending.is_none().then_some(process.instance_id), reason);
            if pending.is_some() {
                process.diagnostics.record("assembly_cancelled", json!({}), false);
            }
        } else if pending.is_some() {
            process.diagnostics.record("assembly_failed", json!({"reason":reason}), true);
            self.router.record_spawn_failure(id, reason);
        } else {
            self.router
                .mark_domain_faulted_for_instance(id, Some(process.instance_id), reason);
        }
        process.terminate_for(attempt.as_ref());
        self.router
            .logger()
            .clear_instance_progress(id, process.instance_id);
        // No state/router locks are held while killing, waiting, or joining workers.
        if process.child.is_some() {
            if let (Some(operation), Some(attempt)) = (operation, attempt.as_ref()) {
                operation.adopt_cleanup_failure(attempt);
            }
            control.state.lock().process = Some(process);
            false
        } else {
            control.state.lock().cleanup_pid = None;
            true
        }
    }

    fn discard_candidate(&self, id: &str, control: &DomainControl, mut candidate: ManagedProcess) {
        let generation = candidate.instance_id;
        self.router.abort_candidate(id, generation);
        candidate.terminate();
        self.router.logger().clear_instance_progress(id, generation);
        if candidate.child.is_some() {
            let diagnostics = candidate.diagnostics.clone();
            control.state.lock().retiring.push(RetiringProcess {
                process: candidate,
                diagnostics,
                deadline: Instant::now(),
            });
        }
        let unused = {
            let mut state = control.state.lock();
            let mut unused = Vec::new();
            if state.process.is_none() {
                let keep = state.assembled.then(|| state.spec.ports.clone()).unwrap_or_default();
                state.forwarders.retain(|_, (binding, forwarder)| {
                    if keep.contains(binding) {
                        true
                    } else {
                        unused.push(forwarder.clone());
                        false
                    }
                });
            }
            unused
        };
        drop(unused);
    }
    fn reap_retiring(
        &self,
        id: &str,
        control: &DomainControl,
        force: bool,
        operation: Option<&ProcessDiagnostics>,
    ) {
        let mut retiring = std::mem::take(&mut control.state.lock().retiring);
        if retiring.is_empty() {
            return;
        }
        retiring.retain_mut(|old| {
            if !force
                && Instant::now() < old.deadline
                && !old
                    .process
                    .bindings
                    .iter()
                    .all(|(relay, backend)| relay.connections(*backend).is_ok_and(|n| n == 0))
            {
                return true;
            }
            let instance = old.process.instance_id;
            self.router.cleanup_draining_instance(id, instance);
            let attempt = operation.map(|op| op.for_process(old.process.pid, instance));
            old.process.terminate_for(Some(attempt.as_ref().unwrap_or(&old.diagnostics)));
            if old.process.child.is_some()
                && let (Some(operation), Some(attempt)) = (operation, attempt.as_ref())
            {
                operation.adopt_cleanup_failure(attempt);
            }
            self.router.logger().clear_instance_progress(id, instance);
            old.process.child.is_some()
        });
        control.state.lock().retiring = retiring;
    }
    fn monitor(&self) {
        for (id, generation, reason) in self.router.failed_output_queues() {
            // A managed receiver owns the drain-before-fault boundary. In-process domains
            // have no reader worker, so their output failures still converge here directly.
            let managed = self.control(&id).is_some_and(|control| {
                // Launch/update owns workers before installing them in DomainState.
                // Do not race that owner while its lifecycle operation is in progress.
                let Some(_operation) = control.operation.try_lock() else {
                    return true;
                };
                self.is_current(&id, &control)
                    && control
                        .state
                        .lock()
                        .process
                        .as_ref()
                        .is_some_and(|p| p.instance_id == generation)
            });
            if !managed {
                self.router
                    .mark_domain_faulted_for_instance(&id, Some(generation), &reason);
            }
        }
        let domains: Vec<_> = self
            .domains
            .read()
            .iter()
            .map(|(id, c)| (id.clone(), c.clone()))
            .collect();
        for (id, control) in domains {
            {
                // The installed process owns ingress activation, including while a
                // candidate waits for readiness. Detach takes that process under this lock.
                let mut state = control.state.lock();
                let DomainState { spec, process, .. } = &mut *state;
                if let Some(process) = process {
                    if !process.ingress_active
                        && process.pending_assembly.is_none()
                        && !process.bindings.is_empty()
                        && process.app_ready.load(Ordering::Acquire)
                        && self.router.domain_status(&id) == Some(crate::core::protocol::DomainStatus::Active)
                    {
                        let switched = process
                            .bindings
                            .iter()
                            .zip(&spec.ports)
                            .all(|((relay, backend), binding)| {
                                let changed = !relay.forwards_to(*backend);
                                if relay.switch(Some(*backend)).is_err() {
                                    return false;
                                }
                                if changed {
                                    let instance = process.instance_id;
                                    self.router.domain_events().publish(&[(&id, instance)], Fact {
                                        event_type: "PortBindingChanged",
                                        cause: "backend_activated",
                                        object: port_event_object(&id, instance, managed_port(binding, *backend)),
                                    });
                                }
                                true
                            });
                        process.ingress_active = switched;
                    }
                }
            }

            if self.shutdown.load(Ordering::Acquire) {
                break;
            }
            let Some(operation) = control.operation.try_lock() else {
                continue;
            };
            if !self.is_current(&id, &control) {
                continue;
            }
            let publication = operation.as_ref().filter(|owner| owner.is_shared())
                .and_then(|owner| owner.view().pin().map(|version| (version, owner)));
            let forwarders: Vec<_> = {
                let state = control.state.lock();
                state.forwarders.values().filter(|_| !state.stopped).map(|(_, relay)| {
                    let backend = if let Some(process) = state.process.as_ref().filter(|process| process.ingress_active) {
                        process.bindings.iter().find(|(binding, _)| Arc::ptr_eq(binding, relay)).map(|(_, backend)| *backend)
                    } else if publication.is_some() && state.process.is_none() {
                        None
                    } else {
                        relay.configured_backend()
                    };
                    (relay.clone(), backend)
                }).collect()
            };
            for (relay, backend) in forwarders {
                if let Err(error) = relay.ensure_alive(publication, backend) {
                    let diagnostics = control.state.lock().process.as_ref().map(|p| p.diagnostics.clone())
                        .unwrap_or_else(|| ProcessDiagnostics::operation(self.router.logger(), "port_recovery", Some(&id)));
                    diagnostics.record_error("port_recovery", &error, false);
                }
            }
            self.reap_retiring(&id, &control, false, None);
            let failed = {
                let mut state = control.state.lock();
                let faulted =
                    self.router.domain_status(&id) == Some(crate::core::protocol::DomainStatus::Faulted);
                if state
                    .process
                    .as_mut()
                    .is_some_and(|p| (faulted && p.pending_assembly.is_none()) || p.exited())
                {
                    state.take_for_cleanup()
                } else {
                    None
                }
            };
            if let Some(mut process) = failed {
                process.observe_exit();
                if !process.diagnostics.has_fault() {
                    process
                        .diagnostics
                        .record("process_disconnected", json!({}), true);
                }
                if !self.stop_owned(&id, &control, process, "domain disconnected", None) {
                    continue;
                }
                let mut state = control.state.lock();
                if state
                    .last_spawn
                    .is_some_and(|at| at.elapsed() > Duration::from_secs(5))
                {
                    state.restart_count = 0;
                }
                if !state.stopped && state.spec.auto_restart
                    && (self.assembly.is_none() || state.assembled)
                {
                    // Public counter includes the final denied restart attempt, as before.
                    state.restart_count = state.restart_count.saturating_add(1);
                    if state
                        .spec
                        .max_restarts
                        .is_none_or(|n| state.restart_count <= n)
                    {
                        state.restart_at = Some(
                            Instant::now() + Duration::from_millis(state.spec.restart_delay_ms),
                        );
                    }
                }
            }
            let restart = {
                let mut state = control.state.lock();
                if !state.stopped && state.restart_at.is_some_and(|at| Instant::now() >= at) {
                    state.restart_at = None;
                    Some(state.spec.clone())
                } else {
                    None
                }
            };
            if let Some(spec) = restart {
                let diagnostics = ProcessDiagnostics::operation(self.router.logger(), "auto_restart", Some(&id));
                match self.launch_supervised(&control, &spec, false, &diagnostics) {

        Ok(process) => {
                        let mut s = control.state.lock();
                        s.process = Some(process);
                        s.last_spawn = Some(Instant::now());
                    }
                    Err(error) => {
                        self.router.record_spawn_failure(&id, &error.to_string());
                        if !diagnostics.has_fault() {
                            diagnostics.record_error("launch", &error, true);
                        }
                        let mut s = control.state.lock();
                        s.restart_count = s.restart_count.saturating_add(1);
                        if s.spec.max_restarts.is_none_or(|max| s.restart_count <= max) {
                            s.restart_at = Some(
                                Instant::now() + Duration::from_millis(s.spec.restart_delay_ms),
                            );
                        }
                    }
                }
            }
        }
    }

    fn launch_supervised(
        &self,
        control: &DomainControl,
        spec: &DomainProcessSpec,
        save: bool,
        diagnostics: &Arc<ProcessDiagnostics>,
    ) -> Result<ManagedProcess, SupervisorError> {
        let staged = self.assembly.is_some();
        let mut process = self.launch_process(control, spec, staged, staged, diagnostics)?;
        if staged {
            process.pending_assembly = Some((spec.clone(), save));
        }
        Ok(process)
    }
}
/// Owns its monitor. The monitor holds only a Weak reference and exits before process teardown.
pub struct DomainSupervisor {
    inner: Arc<DomainSupervisorInner>,
    monitor: Mutex<Option<thread::JoinHandle<()>>>,
}
impl DomainSupervisor {
    pub fn new(router: Arc<KernelRouter>) -> Self {
        Self::with_assembly(router, None, None)
    }

    pub(crate) fn with_assembly(
        router: Arc<KernelRouter>,
        files_root: Option<std::path::PathBuf>,
        assembly: Option<assembly::AssemblyStore>,
    ) -> Self {
        let inner = Arc::new(DomainSupervisorInner {
            #[cfg(test)]
            cutover_fixture: Mutex::new(None),
            #[cfg(target_os = "linux")]
            launcher: linux_launcher::DomainLauncher::default(),
            files_root,
            assembly,
            router,
            domains: RwLock::new(HashMap::new()),
            shutdown: Arc::new(AtomicBool::new(false)),
        });
        let weak = Arc::downgrade(&inner);
        let stop = inner.shutdown.clone();
        let handle = thread::Builder::new()
            .name("kernel-supervisor-monitor".into())
            .spawn(move || {
                while !stop.load(Ordering::Acquire) {
                    if let Some(inner) = weak.upgrade() {
                        inner.monitor();
                    } else {
                        break;
                    }
                    thread::sleep(Duration::from_millis(25));
                }
            })
            .expect("cannot start kernel process monitor");
        Self {
            inner,
            monitor: Mutex::new(Some(handle)),
        }
    }
    pub(crate) fn shutdown_signal(&self) -> Arc<AtomicBool> {
        self.inner.shutdown.clone()
    }
    pub(crate) fn is_shutting_down(&self) -> bool {
        self.inner.shutdown.load(Ordering::Acquire)
    }

    pub(crate) fn persists_assembly(&self) -> bool {
        self.inner.assembly.is_some()
    }
    pub(crate) fn shutdown(&self) {
        self.inner.shutdown.store(true, Ordering::Release);
        if let Some(worker) = self.monitor.lock().take() {
            let _ = worker.join();
        }
        let ids: Vec<_> = self.inner.domains.read().keys().cloned().collect();
        for id in ids {
            let Some(control) = self.inner.control(&id) else {
                continue;
            };
            let Some(_operation) = self.inner.lock_operation(&id, &control) else {
                continue;
            };
            let diagnostics = ProcessDiagnostics::operation(self.router().logger(), "shutdown", Some(&id));
            self.stop_locked(&id, &control, "domain stopped by kernel supervisor", Some(&diagnostics));
            self.inner.reap_retiring(&id, &control, true, Some(&diagnostics));
            let forwarders = std::mem::take(&mut control.state.lock().forwarders);
            drop(forwarders);
        }
    }
    fn require_running(&self, domain: &str) -> Result<(), SupervisorError> {
        if self.is_shutting_down() {
            return Err(SupervisorError::SpawnFailed {
                domain: domain.into(),
                source: std::io::Error::other("kernel host is closing"),
            });
        }
        Ok(())
    }

    fn require_assembly_access(
        &self,
        domain: &str,
        control: &DomainControl,
        needs_spec: bool,
    ) -> Result<(), SupervisorError> {
        let state = control.state.lock();
        if state.assembly_blocked {
            return Err(SupervisorError::AssemblyOutcomeUnknown { sqlite_code: None });
        }
        if needs_spec && self.inner.assembly.is_some() && !state.assembled {
            return Err(SupervisorError::UnknownDomainSpec(domain.into()));
        }
        Ok(())
    }

    pub(crate) fn recover_assembly(&self) -> Result<(), crate::StorageError> {
        let Some(assembly) = &self.inner.assembly else { return Ok(()) };
        let specs = assembly.load()?;
        let domains: Vec<_> = specs.into_iter().filter_map(|spec| {
            if spec.domain_id == crate::core::protocol::KERNEL_DOMAIN_ID {
                let diagnostics = ProcessDiagnostics::operation(self.router().logger(), "restore", Some(&spec.domain_id));
                if let Err(error) = DomainSupervisorInner::validate_spec(&spec) {
                    diagnostics.record_error("restore_failed", &error, true);
                }
                return None;
            }
            let control = self.inner.ensure_control(&spec);
            control.state.lock().assembled = true;
            Some((spec, control))
        }).collect();
        for (spec, control) in domains {
            let id = spec.domain_id.clone();
            let _operation = control.operation.lock();
            let diagnostics = ProcessDiagnostics::operation(self.router().logger(), "restore", Some(&id));
            let result = DomainSupervisorInner::validate_spec(&spec)
                .and_then(|()| self.spawn_locked(&control, spec, false, &diagnostics));
            if let Err(error) = result {
                diagnostics.record_error("restore_failed", &error, true);
                self.inner.router.record_spawn_failure(&id, "domain recovery failed");
            }
        }
        Ok(())
    }

    fn finish_pending_assembly(&self, id: &str, generation: u64) {
        let Some(control) = self.inner.control(id) else { return };
        let Some(mut operation) = self.inner.lock_operation(id, &control) else { return };
        if self.is_shutting_down() {
            return;
        }
        let (process, spec, save) = {
            let mut state = control.state.lock();
            let Some(process) = state.process.as_mut().filter(|process| process.instance_id == generation) else {
                return;
            };
            let Some((spec, save)) = process.pending_assembly.take() else { return };
            (state.take_for_cleanup().unwrap(), spec, save)
        };
        let _ = self.commit_candidate(&control, &mut operation, spec, process, save);
        control.state.lock().cleanup_pid = None;
    }

    fn fence_assembly(&self, id: &str, control: &DomainControl, diagnostics: &ProcessDiagnostics) {
        control.state.lock().assembly_blocked = true;
        self.stop_locked(id, control, "assembly outcome requires reopening the database", Some(diagnostics));
        self.inner.reap_retiring(id, control, true, Some(diagnostics));
    }
    pub fn router(&self) -> &Arc<KernelRouter> {
        &self.inner.router
    }
    pub fn is_stopped(&self, id: &str) -> bool {
        self.inner
            .control(id)
            .is_some_and(|c| c.state.lock().stopped)
    }
    pub fn restart_count(&self, id: &str) -> u32 {
        self.inner
            .control(id)
            .map_or(0, |c| c.state.lock().restart_count)
    }
    pub fn respawn_domain(&self, id: &str) -> Result<u32, SupervisorError> {
        let diagnostics = ProcessDiagnostics::operation(self.router().logger(), "restart", Some(id));
        self.respawn_operation(id, &diagnostics).inspect_err(|error| {
            if !diagnostics.has_fault() {
                diagnostics.record_error("restart", error, true);
            }
        })
    }

    pub(crate) fn respawn_operation(
        &self,
        id: &str,
        diagnostics: &Arc<ProcessDiagnostics>,
    ) -> Result<u32, SupervisorError> {
        self.require_running(id)?;
        let control = self
            .inner
            .control(id)
            .ok_or_else(|| SupervisorError::UnknownDomainSpec(id.into()))?;
        let _operation = self
            .inner
            .lock_operation(id, &control)
            .ok_or_else(|| SupervisorError::UnknownDomainSpec(id.into()))?;
        self.require_running(id)?;
        self.require_assembly_access(id, &control, true)?;
        let spec = control.state.lock().spec.clone();
        DomainSupervisorInner::validate_spec(&spec).inspect_err(|error| {
            diagnostics.record_error("validation", error, true);
        })?;
        self.spawn_locked(&control, spec, false, diagnostics)
    }
    pub fn get_spec(&self, id: &str) -> Option<DomainProcessSpec> {
        self.inner.control(id).map(|c| c.state.lock().spec.clone())
    }
    pub(crate) fn inspect_domain<T>(&self, id: &str, read: impl FnOnce(Option<&DomainState>) -> T) -> T {
        let control = self.inner.control(id);
        let state = control.as_ref().map(|control| control.state.lock());
        // The reader may snapshot Router's directory in the same lock order as
        // publication. Neither the operation lock nor relay control is needed.
        read(state.as_deref())
    }

    pub(crate) fn managed_domain_ids(&self) -> Vec<String> {
        let mut ids: Vec<_> = self.inner.domains.read().keys().cloned().collect();
        ids.sort();
        ids
    }

    pub fn list_specs(&self) -> Vec<DomainProcessSpec> {
        let controls: Vec<_> = self.inner.domains.read().values().cloned().collect();
        let mut specs: Vec<_> = controls
            .into_iter()
            .map(|c| c.state.lock().spec.clone())
            .collect();
        specs.sort_by(|a, b| a.domain_id.cmp(&b.domain_id));
        specs
    }
    pub fn spawn_process_domain(&self, spec: DomainProcessSpec) -> Result<u32, SupervisorError> {
        let diagnostics = ProcessDiagnostics::operation(self.router().logger(), "start", Some(&spec.domain_id));
        self.start_operation(spec, &diagnostics).inspect_err(|error| {
            if !diagnostics.has_fault() {
                diagnostics.record_error("start", error, true);
            }
        })
    }

    pub(crate) fn start_operation(
        &self,
        spec: DomainProcessSpec,
        diagnostics: &Arc<ProcessDiagnostics>,
    ) -> Result<u32, SupervisorError> {
        self.with_spawn_operation(spec, |control, spec| {
            self.spawn_locked(control, spec, true, diagnostics)
        })
    }

    pub(crate) fn attach_process_domain(
        &self,
        spec: DomainProcessSpec,
        diagnostics: &Arc<ProcessDiagnostics>,
    ) -> Result<Option<u32>, SupervisorError> {
        self.with_spawn_operation(spec, |control, spec| {
            let state = control.state.lock();
            let already_attached = state.pid().is_some() && !state.stopped;
            drop(state);
            if already_attached {
                return Ok(None);
            }
            self.spawn_locked(control, spec, true, diagnostics).map(Some)
        })
    }
    fn with_spawn_operation<T>(
        &self,
        spec: DomainProcessSpec,
        action: impl FnOnce(&DomainControl, DomainProcessSpec) -> Result<T, SupervisorError>,
    ) -> Result<T, SupervisorError> {
        let id = &spec.domain_id;
        self.require_running(id)?;
        let control = self.inner.ensure(&spec)?;
        let _operation = self
            .inner
            .lock_operation(id, &control)
            .ok_or_else(|| SupervisorError::UnknownDomainSpec(id.clone()))?;
        self.require_running(id)?;
        self.require_assembly_access(id, &control, false)?;
        action(&control, spec)
    }
    fn spawn_locked(
        &self,
        control: &DomainControl,
        spec: DomainProcessSpec,
        save: bool,
        diagnostics: &Arc<ProcessDiagnostics>,
    ) -> Result<u32, SupervisorError> {
        let id = &spec.domain_id;
        let previous = {
            let mut state = control.state.lock();
            state.stopped = false;
            state.restart_count = 0;
            state.restart_at = None;
            state.take_for_cleanup()
        };
        if let Some(process) = previous {
            if !self
                .inner
                .stop_owned(id, control, process, "domain restarted", Some(diagnostics))
            {
                return Err(SupervisorError::SpawnFailed {
                    domain: id.clone(),
                    source: std::io::Error::other("previous domain process could not be reaped"),
                });
            }
        }
        let process = match self.inner.launch_supervised(control, &spec, save, diagnostics) {

        Ok(process) => process,
            Err(error) => {
                if !diagnostics.has_fault() {
                    diagnostics.record_error("launch", &error, true);
                }
                self.inner
                    .router
                    .record_spawn_failure(id, &error.to_string());
                return Err(error);
            }
        };
        let pid = process.pid;
        let mut state = control.state.lock();
        if self.inner.assembly.is_none() {
            state.spec = spec;
        } else {
            state.assembly_operation = Some(diagnostics.id);
        }
        state.process = Some(process);
        state.last_spawn = Some(Instant::now());
        Ok(pid)
    }
    pub fn stop_process_domain(&self, id: &str) -> bool {
        self.stop_operation(id, &ProcessDiagnostics::operation(self.router().logger(), "stop", Some(id)))
    }

    pub(crate) fn stop_operation(&self, id: &str, diagnostics: &Arc<ProcessDiagnostics>) -> bool {
        if id == crate::core::protocol::KERNEL_DOMAIN_ID {
            return false;
        }
        let Some(control) = self.inner.control(id) else {
            return false;
        };
        let Some(_operation) = self.inner.lock_operation(id, &control) else {
            return false;
        };
        self.stop_locked(
            id,
            &control,
            "domain stopped by kernel supervisor",
            Some(diagnostics),
        )
    }
    fn stop_locked(
        &self,
        id: &str,
        control: &DomainControl,
        reason: &str,
        diagnostics: Option<&ProcessDiagnostics>,
    ) -> bool {
        let process = {
            let mut state = control.state.lock();
            state.stopped = true;
            state.restart_at = None;
            state.take_for_cleanup()
        };
        if let Some(process) = process {
            self.inner
                .stop_owned(id, control, process, reason, diagnostics)
        } else {
            self.inner
                .router
                .mark_domain_stopped_for_instance(id, None, reason);
            self.inner.router.logger().clear_domain_progress(id);
            false
        }
    }
    /// Fully unloads a process domain: stops its process tree and any retiring generations,
    /// releases its public port forwarders, and removes its spec and runtime registry entries
    /// from both supervisor and router/observer. Returns true when a running process
    /// was stopped and the domain was unloaded.
    pub fn detach_process_domain(&self, id: &str) -> bool {
        let diagnostics = ProcessDiagnostics::operation(self.router().logger(), "detach", Some(id));
        matches!(
            self.detach_process_domain_result(id, &diagnostics),
            DetachOutcome::Detached { was_running: true }
        )
    }

    pub(crate) fn detach_process_domain_result(
        &self,
        id: &str,
        diagnostics: &Arc<ProcessDiagnostics>,
    ) -> DetachOutcome {
        if id == crate::core::protocol::KERNEL_DOMAIN_ID {
            return DetachOutcome::UnknownDomain;
        }
        let Some(control) = self.inner.control(id) else {
            return DetachOutcome::UnknownDomain;
        };
        let Some(_operation) = self.inner.lock_operation(id, &control) else {
            return DetachOutcome::UnknownDomain;
        };
        if self.require_assembly_access(id, &control, false).is_err() {
            return DetachOutcome::AssemblyOutcomeUnknown;
        }
        let was_running = self.stop_locked(
            id,
            &control,
            "domain detached by kernel supervisor",
            Some(diagnostics),
        );
        self.inner
            .reap_retiring(id, &control, true, Some(diagnostics));
        let forwarders: Vec<_> = {
            let state = control.state.lock();
            if state.process.is_some() || !state.retiring.is_empty() {
                return DetachOutcome::CleanupIncomplete;
            }
            state.forwarders.values().map(|(_, relay)| relay.clone()).collect()
        };
        for relay in &forwarders {
            if let Err(error) = relay.close() {
                diagnostics.record_error("ingress_cleanup", &error, true);
                return DetachOutcome::CleanupIncomplete;
            }
        }
        control.state.lock().forwarders.clear();
        drop(forwarders);
        let assembled = control.state.lock().assembled;
        if let Some(assembly) = self.inner.assembly.as_ref().filter(|_| assembled) {
            if let Err(error) = assembly.change(id, None, || Ok(())) {
                diagnostics.record_error(error.assembly_code().unwrap(), &error, true);
                if error.requires_recovery() {
                    self.fence_assembly(id, &control, diagnostics);
                    return DetachOutcome::AssemblyOutcomeUnknown;
                }
                return DetachOutcome::AssemblyPersistenceFailed;
            }
        }
        self.inner.router.remove_domain(id);
        // Publish absence only after all name-based cleanup has completed.
        self.inner.domains.write().remove(id);
        diagnostics.record("detached", json!({"was_running":was_running}), false);
        DetachOutcome::Detached { was_running }
    }
    pub fn attach_in_process_domain(&self, id: &str) -> DomainPipeClient {
        let (tx, rx) =
            outbox::hosted_channel(self.inner.router.ledger());
        let generation = self.inner.router.attach_domain_pipe(id, tx);
        DomainPipeClient::new(id.into(), generation, self.inner.router.clone(), Mutex::new(rx))
    }
    pub fn get_pid(&self, id: &str) -> Option<u32> {
        self.inner.control(id).and_then(|c| c.state.lock().pid())
    }
    /// Updates a managed domain using an explicit or previously assembled specification.
    ///
    /// 读取/解析失败一律冒泡，避免"文件坏了却静默成功"。
    pub fn update_process_domain(
        &self,
        id: &str,
        new_spec: Option<DomainProcessSpec>,
        _probe_handler: Option<&str>,
        timeout: Duration,
    ) -> Result<DomainUpdateResult, SupervisorError> {
        let diagnostics = ProcessDiagnostics::operation(self.router().logger(), "update", Some(id));
        self.update_operation(id, new_spec, timeout, &diagnostics).inspect_err(|error| {
            if !diagnostics.has_fault() {
                diagnostics.record_error("update_validation", error, true);
            }
        })
    }

    pub(crate) fn update_operation(
        &self,
        id: &str,
        new_spec: Option<DomainProcessSpec>,
        timeout: Duration,
        diagnostics: &Arc<ProcessDiagnostics>,
    ) -> Result<DomainUpdateResult, SupervisorError> {
        self.require_running(id)?;
        let explicit_spec = new_spec.is_some();
        let (control, spec) = if let Some(spec) = new_spec {
            if spec.domain_id != id {
                return Err(SupervisorError::UpdateValidationFailed {
                    domain: id.into(),
                    reason: "candidate domain identity mismatch".into(),
                });
            }
            (self.inner.ensure(&spec)?, Some(spec))
        } else if let Some(control) = self.inner.control(id) {
            (control, None)
        } else {
            return Err(SupervisorError::UnknownDomainSpec(id.into()));
        };
        let mut operation = self
            .inner
            .lock_operation(id, &control)
            .ok_or_else(|| SupervisorError::UnknownDomainSpec(id.into()))?;
        self.require_running(id)?;
        self.require_assembly_access(id, &control, !explicit_spec)?;
        let spec = match spec {
            Some(spec) => spec,
            None => {
                let spec = control.state.lock().spec.clone();
                DomainSupervisorInner::validate_spec(&spec)?;
                spec
            }
        };
        let binding_changed = {
            let state = control.state.lock();
            state.process.is_some() && state.spec.ports != spec.ports
        };
        if binding_changed {
            return Err(SupervisorError::UpdateValidationFailed{domain:id.into(),reason:"public binding changes require host binding migration; existing process retained".into()});
        }
        let pending = {
            let mut state = control.state.lock();
            if state.process.as_ref().is_some_and(|p| p.pending_assembly.is_some()) {
                state.take_for_cleanup()
            } else {
                None
            }
        };
        if let Some(process) = pending {
            control.state.lock().stopped = true;
            if !self.inner.stop_owned(id, &control, process, "assembly replaced by update", None) {
                return Err(SupervisorError::UpdateValidationFailed {
                    domain: id.into(),
                    reason: "pending process could not be reaped".into(),
                });
            }
        }
        let has_process = control.state.lock().process.is_some();
        if !has_process && self.inner.assembly.is_none() {
            let pid = self.spawn_locked(&control, spec, false, diagnostics)?;
            return Ok(DomainUpdateResult {
                domain_id: id.into(),
                new_pid: pid,
                old_pid: None,
                instance_id: self.inner.router.domain_instance_id(id).unwrap_or(0),
                status: "started".into(),
                association_warnings: Vec::new(),
            });
        }
        let save_spec = self.inner.assembly.is_some() && explicit_spec;
        let mut candidate = self.inner.launch(&control, &spec, true, diagnostics)?;
        let generation = candidate.instance_id;
        let ready = |process: &ManagedProcess| {
            process.app_ready.load(Ordering::Acquire)
                && self.inner.router.is_candidate_ready(id, generation)
        };
        let deadline = Instant::now() + timeout;
        let mut ready_before_deadline = false;
        while Instant::now() < deadline
            && !candidate.exited()
            && !candidate.drain.load(Ordering::Acquire)
            && !self.inner.shutdown.load(Ordering::Acquire)
        {
            if ready(&candidate) {
                ready_before_deadline = Instant::now() < deadline;
                break;
            }
            thread::sleep(Duration::from_millis(10));
        }
        if self.is_shutting_down()
            || candidate.exited()
            || candidate.drain.load(Ordering::Acquire)
            || !ready_before_deadline
            || !ready(&candidate)
        {
            let stage = if self.is_shutting_down() {
                "shutdown"
            } else if candidate.exit_status.is_some() || candidate.drain.load(Ordering::Acquire) {
                "candidate_disconnected"
            } else if !self.inner.router.is_candidate_ready(id, generation) {
                "registration_timeout"
            } else {
                "application_readiness_timeout"
            };
            // Classify readiness before rollback removes the candidate and closes its outbox.
            if stage != "candidate_disconnected" {
                diagnostics.record(stage, json!({}), true);
            }
            // Process exit may be observed before the receive worker has consumed
            // the final application-startup error frame already in its pipe.
            // Give that worker a bounded chance to finish before reporting the
            // candidate failure; do not stop it or discard its buffered input.
            if candidate.exit_status.is_some() {
                let evidence_deadline = Instant::now() + Duration::from_millis(300);
                while !candidate
                    .workers
                    .get(1)
                    .is_some_and(|worker| worker.is_finished())
                    && Instant::now() < evidence_deadline
                {
                    thread::sleep(Duration::from_millis(5));
                }
            }
            if stage == "candidate_disconnected" {
                diagnostics.record(stage, json!({}), true);
            }
            let failure = diagnostics.failure_summary();
            self.inner.discard_candidate(id, &control, candidate);
            return Err(SupervisorError::UpdateValidationFailed {
                domain: id.into(),
                reason: format!("candidate exited or failed application readiness: {failure}"),
            });
        }
        self.commit_candidate(&control, &mut operation, spec, candidate, save_spec)
    }

    fn commit_candidate(
        &self,
        control: &DomainControl,
        operation: &mut Option<Publisher>,
        spec: DomainProcessSpec,
        candidate: ManagedProcess,
        save_spec: bool,
    ) -> Result<DomainUpdateResult, SupervisorError> {
        let id = spec.domain_id.clone();
        let id = id.as_str();
        let pid = candidate.pid;
        let generation = candidate.instance_id;
        let diagnostics = candidate.diagnostics.clone();
        let failure = |reason: String| SupervisorError::UpdateValidationFailed {
            domain: id.into(),
            reason,
        };
        let mut candidate = Some(candidate);
        #[cfg(test)]
        let mut fixture = self.inner.cutover_fixture.lock().take().unwrap_or_default();
        let cutover = (|| -> Result<_, SupervisorError> {
            let bindings = candidate.as_ref().unwrap().bindings.clone();
            #[cfg(test)]
            if fixture.reject_session {
                return Err(failure("fixture: session preparation rejected".into()));
            }
            if operation.as_ref().is_none_or(|owner| !bindings.is_empty() && !owner.is_shared()) {
                *operation = Some(if bindings.is_empty() {
                    Publisher::local()
                } else {
                    Publisher::new().map_err(|error| failure(error.to_string()))?
                });
            }
            let publisher = operation.as_mut().unwrap();
            let current = publisher.view().pin().expect("owned publication is active");
            let mut relays: Vec<_> = bindings.iter().map(|(relay, backend)| PrepareRelay {
                relay,
                current,
                backend: *backend,
                #[cfg(test)]
                terminate_before_prepare: fixture.terminate_relay == Some(relay.listen_address()),
            }).collect();
            let mut steps: Vec<&mut dyn Prepare<Error = std::io::Error>> = relays.iter_mut()
                .map(|relay| relay as &mut dyn Prepare<Error = std::io::Error>).collect();
            let mut prepared = publisher.prepare(current, &mut steps).map_err(|error| {
                failure(match error {
                    TransactionError::Prepare { error, .. } => format!("ingress prepare failed: {error}"),
                    other => format!("cannot prepare publication: {other:?}"),
                })
            })?;

            #[cfg(test)]
            if let Some(before_publish) = fixture.before_publish.take() {
                before_publish(candidate.as_mut().unwrap());
            }

            // Freeze only the target's frame and generation changes during the
            // durable decision. The runtime publication keeps the existing lock order.
            let gate = self.inner.router.domain_gate(id);
            let _frames = gate.lock();
            let registration = self.inner.router.registration_publication_gate(id);
            let _registration = registration.lock();
            let process = candidate.as_mut().unwrap();
            #[cfg(test)]
            if let Some(at_publish) = fixture.at_publish.take() {
                at_publish(process);
            }
            let mut exit_observation = None;
            let mut eligible = || {
                #[cfg(test)]
                if let Some(before_commit) = fixture.before_assembly_commit.take() {
                    before_commit(process);
                }
                if self.is_shutting_down() {
                    return Err(failure("candidate lost readiness before commit".into()));
                }
                // Keep the liveness check inside the durable decision. Recording
                // diagnostics can open a recovered log store and needs its own write.
                let observed = process.poll_exit();
                let disconnected = observed.rx_finished || observed.should_drain();
                exit_observation = Some(observed);
                if disconnected
                    || process.drain.load(Ordering::Acquire)
                    || !self.inner.router.is_candidate_ready(id, generation)
                {
                    return Err(failure("candidate lost readiness before commit".into()));
                }
                Ok(())
            };
            let decision = if save_spec {
                self.inner.assembly.as_ref().unwrap().change(id, Some(&spec), eligible)
            } else {
                eligible()
            };
            if let Some(observed) = exit_observation {
                process.apply_exit(observed);
            }
            decision?;
            #[cfg(test)]
            if let Some(after_decision) = fixture.after_durable_decision.take() {
                after_decision(process);
            }
            if save_spec && process.drain.load(Ordering::Acquire) {
                return Err(SupervisorError::AssemblyCommittedNotPublished);
            }
            self.inner.router.with_candidate_association_snapshot(id, generation, |association_snapshot| {
                let mut state = control.state.lock();
                #[cfg(test)]
                let rejected = fixture.reject_publication;
                #[cfg(not(test))]
                let rejected = false;
                let (declaration, observation, invalidated) = self
                    .inner
                    .router
                    .publish_managed_candidate_locked(id, generation, || !rejected && prepared.publish())
                    .ok_or_else(|| {
                        if save_spec {
                            SupervisorError::AssemblyCommittedNotPublished
                        } else {
                            failure("candidate lost readiness before commit".into())
                        }
                    })?;
                let published_at = Instant::now();
                candidate.as_mut().unwrap().ingress_active = true;
                state.spec = spec;
                state.assembled |= save_spec;
                state.stopped = false;
                state.restart_count = 0;
                state.last_spawn = Some(Instant::now());
                let previous = state.process.take();
                state.process = candidate.take();
                // A candidate subscription starts at the binding state installed by
                // this transaction. No snapshot or change is sent before publication.
                self.inner.router.activate_domain_events(id, generation, &invalidated, || {
                    state.port_event_snapshot(id, generation)
                }, association_snapshot);
                Ok((previous, declaration, observation, invalidated, published_at))
            })
        })();
        let (previous, association_declaration, observation, invalidated, published_at) = match cutover {
            Ok(committed) => committed,
            Err(error) => {
                let stage = error.assembly_code().unwrap_or("candidate_cutover");
                diagnostics.record_error(stage, &error, true);
                self.inner.discard_candidate(id, control, candidate.take().unwrap());
                if error.requires_recovery() {
                    self.fence_assembly(id, control, &diagnostics);
                } else if control.state.lock().process.is_none() {
                    self.inner.router.record_spawn_failure(id, stage);
                }
                return Err(error);
            }
        };
        self.inner.router.finish_cutover_sessions(invalidated);
        let old_pid = previous.as_ref().map(|process| process.pid);
        if let Some(mut old) = previous {
            let old_instance = old.instance_id;
            if old.bindings.is_empty() {
                let deadline = published_at + Duration::from_millis(600);
                thread::sleep(deadline.saturating_duration_since(Instant::now()));
                self.inner
                    .router
                    .cleanup_draining_instance(id, old.instance_id);
                let retirement = diagnostics.retirement(old.pid, old_instance);
                old.terminate_for(Some(&retirement));
                self.inner
                    .router
                    .logger()
                    .clear_instance_progress(id, old_instance);
            } else {
                self.inner
                    .router
                    .logger()
                    .clear_instance_progress(id, old_instance);
                control.state.lock().retiring.push(RetiringProcess {
                    diagnostics: diagnostics.retirement(old.pid, old_instance),
                    process: old,
                    deadline: published_at + Duration::from_secs(30),
                });
            }
        }
        // Both authoritative views are installed and retirement has been handed
        // off. A slow observation must not hold the frame or directory locks.
        #[cfg(test)]
        if let Some(before_observation) = fixture.before_observation.take() {
            before_observation();
        }
        self.inner
            .router
            .observe_candidate_publication(id, generation, &observation);
        let association_warnings = self.inner.router.confirm_association_declaration(id, generation, &association_declaration);
        if save_spec {
            diagnostics.record("assembly_committed", json!({}), false);
        }
        Ok(DomainUpdateResult {
            domain_id: id.into(),
            new_pid: pid,
            old_pid,
            instance_id: generation,
            status: if old_pid.is_some() { "updated" } else { "started" }.into(),
            association_warnings,
        })
    }
}
impl Drop for DomainSupervisor {
    fn drop(&mut self) {
        self.shutdown();
    }
}

/// Ergonomic handle representing a Domain's bound pipe endpoint.
/// Exposes the exact 3 primitives a Domain needs:
/// 1. `register_handlers`
/// 2. `send` (plus convenience storage message helpers)
/// 3. `report_receipt` / `recv_frame`

#[cfg(test)]
mod domain_resource_acceptance {
    use super::*;
    #[test]
    fn dynamic_domain_metadata_has_explicit_limit_without_breaking_existing_control() {
        let k = crate::AtelierKernel::new_in_memory().unwrap();
        for n in 0..1024 {
            k.supervisor()
                .inner
                .ensure(&DomainProcessSpec::new(
                    format!("bounded_{n}"),
                    "never-executed",
                    vec![],
                ))
                .unwrap();
        }
        assert!(
            k.supervisor()
                .inner
                .ensure(&DomainProcessSpec::new(
                    "over-limit",
                    "never-executed",
                    vec![]
                ))
                .is_err()
        );
        assert!(
            k.supervisor()
                .inner
                .ensure(&DomainProcessSpec::new(
                    "bounded_0",
                    "never-executed",
                    vec![]
                ))
                .is_ok()
        );
        assert_eq!(k.supervisor().list_specs().len(), 1024);
    }
}

#[cfg(test)]
mod exit_drain_regression {
    use super::*;
    #[test]
    fn exited_child_must_not_cancel_its_buffered_receipts() {
        let k = crate::AtelierKernel::new_in_memory().unwrap();
        let mut child = Command::new(if cfg!(windows) { "python" } else { "python3" })
            .args(["-c", "import struct,sys; [sys.stdout.buffer.write(struct.pack('>4sQQ',b'AK02',len(b),0)+b) for b in (b'received',b'started',b'completed')]"])
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        let input = child.stdout.take().unwrap();
        let pid = child.id();
        let stop = Arc::new(AtomicBool::new(false));
        let (release, paused) = mpsc::channel();
        let (lines, records) = mpsc::channel();
        let flag = stop.clone();
        let rx = thread::spawn(move || {
            paused.recv().unwrap();
            pump_frames(input, &flag, None, |parts| {
                lines.send(String::from_utf8(parts.envelope).unwrap()).unwrap();
                Ok(())
            })
            .unwrap();
        });
        child.wait().unwrap(); // OS exit is certain, while all receipts remain unread.
        let (output, _inbox) = outbox::channel(k.ledger().db_conn.as_ref().unwrap().clone());
        let mut process = ManagedProcess {
            instance_id: 1,
            pid,
            child: Some(child),
            tree: DomainTree::detached(pid),
            diagnostics: Arc::new(ProcessDiagnostics::new("probe", pid, 1)),
            wait_failure: None,
            exit_status: None,
            cleanup_requested: None,
            stop,
            drain: Arc::new(AtomicBool::new(false)),
            output,
            workers: vec![thread::spawn(|| {}), rx],
            output_workers: Vec::new(),
            output_stop: Arc::new(AtomicBool::new(false)),
            app_ready: Arc::new(AtomicBool::new(false)),
            pending_assembly: None,
            bindings: Vec::new(),
            ingress_active: false,
        };
        let premature = process.exited();
        release.send(()).unwrap(); // Always release before assertion, including on the old code.
        let deadline = Instant::now() + Duration::from_secs(2);
        while !process.workers[1].is_finished() && Instant::now() < deadline {
            thread::sleep(Duration::from_millis(1));
        }
        assert!(
            !premature,
            "OS exit or a finished writer must not cancel unread inbound frames"
        );
        assert_eq!(
            records.try_iter().collect::<Vec<_>>(),
            ["received", "started", "completed"]
        );
    }
}

#[cfg(all(test, unix))]
mod bounded_transport_drain_test {
    use super::*;
    // Windows 上的 std pipe 需要 PeekNamedPipe 轮询；该轮询已内建到端点 reader，
    // 此测试的旧 std-pipe 路径只在 Unix 上仍可非阻塞地验证 drain 行为。
    #[cfg(unix)]
    #[test]
    fn failed_transport_drains_available_frames_without_waiting_for_inherited_writer() {
        use std::io::Write;
        let (input, mut inherited_writer) = std::io::pipe().unwrap();
        #[cfg(unix)]
        nonblocking(&input).unwrap();
        for stage in ["received", "started", "completed"] {
            inherited_writer.write_all(&wire::header(stage.len(), 0)).unwrap();
            inherited_writer.write_all(stage.as_bytes()).unwrap();
        }
        let mut lines = Vec::new();
        let result = pump_frames(
            input,
            &AtomicBool::new(false),
            Some(&AtomicBool::new(true)),
            |parts| { lines.push(String::from_utf8(parts.envelope).unwrap()); Ok(()) },
        );
        assert!(result.is_err());
        assert_eq!(lines, ["received", "started", "completed"]);
        // The writer is intentionally still alive: no timeout or EOF was needed to finish.
        drop(inherited_writer);
    }
}

/// 日志解码与 IPC 解码的分界：日志必须容错，协议必须严格。
/// 独立模块、不带 cfg(unix)——这条行为在 Windows 上同样要守。
#[cfg(test)]
mod log_decode_tests {
    use super::*;

    #[test]
    fn log_pump_keeps_its_existing_line_limit() {
        let mut input = vec![b'x'; MAX_DIAGNOSTIC_LINE];
        input[MAX_DIAGNOSTIC_LINE - 1] = b'\n';
        input.extend(std::iter::repeat_n(b'x', MAX_DIAGNOSTIC_LINE + 1));
        let mut lines = Vec::new();
        let result = pump_lines_lossy(&input[..], &AtomicBool::new(false), |line| {
            lines.push(line.len());
        });
        assert_eq!(lines, [MAX_DIAGNOSTIC_LINE]);
        assert_eq!(result.unwrap_err().kind(), std::io::ErrorKind::InvalidData);
    }

    #[test]
    fn log_pump_keeps_lines_with_invalid_utf8_but_ipc_pump_rejects_them() {
        use std::io::Write;

        // GBK 的“错误”两字（0xB4 0xED 0xCE 0xF3）不是合法 UTF-8
        let (input, mut writer) = std::io::pipe().unwrap();
        writer.write_all(b"before\n\xb4\xed\xce\xf3 boom\nafter\n").unwrap();
        drop(writer);
        let mut lines = Vec::new();
        let result = pump_lines_lossy(input, &AtomicBool::new(false), |line| {
            lines.push(line.trim_end().to_owned())
        });
        assert!(result.is_ok(), "lossy log pump must not fail: {result:?}");
        assert_eq!(lines.len(), 3, "all three lines must survive: {lines:?}");
        assert_eq!(lines[0], "before");
        assert!(lines[1].ends_with("boom"), "{}", lines[1]);
        assert_eq!(lines[2], "after");

        // 同样的字节走 IPC 通道必须报错：协议帧坏了不能静默
        let (input, mut writer) = std::io::pipe().unwrap();
        writer.write_all(&wire::header(5, 0)).unwrap();
        writer.write_all(b"\xb4\xed\xce\xf3\n").unwrap();
        drop(writer);
        let strict = pump_frames(input, &AtomicBool::new(false), None, |parts| parts.decode().map(drop));
        assert!(strict.is_err(), "strict IPC pump must reject invalid utf-8");
    }
}

#[cfg(test)]
mod diagnostic_pipe_tests {
    use super::*;
    #[test]
    fn broken_pipe_preserves_operating_system_error() {
        let (reader, mut writer) = std::io::pipe().unwrap();
        drop(reader);
        let frame: KernelToDomainFrame = serde_json::from_value(json!({
            "frame_type":"receipt","message_id":"probe","logical_id":"probe","seq":1,
            "source_domain":"kernel","target":"probe.ping","message_type":"Durable",
            "status":"completed","timestamp":0,"data":null
        }))
        .unwrap();
        let packet = crate::core::packet::Packet::new(frame, None).unwrap();
        let error = write_frame(&mut writer, &packet, &AtomicBool::new(false)).unwrap_err();
        #[cfg(unix)]
        assert_eq!(error.kind(), std::io::ErrorKind::BrokenPipe);
        let details = io_error(&error);
        assert_eq!(details["raw_os_error"], json!(error.raw_os_error()));
        assert_ne!(
            details["message"],
            "domain transport ended after draining buffered frames"
        );
    }
}

#[cfg(test)]
mod process_reaping_tests {
    use super::*;

    #[test]
    fn registry_accepts_more_than_1024_managed_specs_without_spawning() {
        let kernel = crate::AtelierKernel::new_in_memory().unwrap();
        let supervisor = kernel.supervisor();
        for index in 0..1025 {
            let name = format!("fixture{index}");
            let spec = DomainProcessSpec::new(&name, "unused", Vec::new());
            supervisor.with_spawn_operation(spec, |control, _| {
                assert!(control.state.lock().process.is_none());
                Ok(())
            }).unwrap();
        }
        assert_eq!(supervisor.managed_domain_ids().len(), 1025);
        assert!(supervisor.inner.control("fixture1024").is_some());
    }

    #[test]
    fn lifecycle_workers_cross_old_admission_limit_and_wait_on_the_domain_lock() {
        use crate::core::protocol::ContractStatus;
        let kernel = crate::AtelierKernel::new_in_memory().unwrap();
        kernel.logger().set_console_enabled(false);
        let supervisor = kernel.supervisor();
        let caller = kernel.attach_domain("caller");
        let spec = DomainProcessSpec::new("fixture", "unused", Vec::new());
        let count = 35;
        let mut ids = std::collections::HashSet::new();
        supervisor.with_spawn_operation(spec, |_, _| {
            for _ in 0..count {
                ids.insert(caller.send_one(vec!["kernel.supervisor".into()], "StopDomain",
                    json!({"domain":"fixture"}), json!({})));
            }
            let mut started = std::collections::HashSet::new();
            while started.len() < count {
                let KernelToDomainFrame::Receipt(receipt) = caller.recv_frame_timeout(Duration::from_secs(5)).unwrap()
                else { panic!("expected lifecycle receipt") };
                assert!(ids.contains(&receipt.message_id));
                assert!(!receipt.status.is_terminal());
                if receipt.status == ContractStatus::Started { started.insert(receipt.message_id); }
            }
            assert_eq!(kernel.ledger().retention_counts()["resident_records"], count);
            Ok(())
        }).unwrap();
        let completions: std::collections::HashSet<_> = (0..count).map(|_| {
            let receipt = crate::receipt_fixture::terminal(&caller, None);
            assert_eq!(receipt.status, ContractStatus::Completed);
            receipt.message_id
        }).collect();
        assert_eq!(completions, ids);
        assert_eq!(kernel.ledger().retention_counts()["resident_records"], 0);
    }

    #[test]
    fn domain_operation_requires_current_registry_ownership() {
        let kernel = crate::AtelierKernel::new_in_memory().unwrap();
        let supervisor = kernel.supervisor();
        let spec = DomainProcessSpec::new("fixture", "unused", Vec::new());
        let original = supervisor.inner.ensure(&spec).unwrap();
        let operation = supervisor
            .inner
            .lock_operation("fixture", &original)
            .unwrap();
        let enrolled = supervisor.inner.ensure(&spec).unwrap();
        assert!(Arc::ptr_eq(&original, &enrolled));
        assert!(enrolled.operation.try_lock().is_none());

        let other = DomainProcessSpec::new("independent", "unused", Vec::new());
        supervisor.inner.ensure(&other).unwrap();
        thread::scope(|scope| {
            let (done_tx, done_rx) = mpsc::channel();
            scope.spawn(move || {
                supervisor.detach_process_domain("independent");
                done_tx.send(()).unwrap();
            });
            let independent = done_rx.recv_timeout(Duration::from_secs(5));
            drop(operation);
            independent.expect("an independent domain must finish while the first is locked");
        });

        assert_eq!(
            supervisor.detach_process_domain_result(
                "fixture",
                &ProcessDiagnostics::operation(supervisor.router().logger(), "detach", Some("fixture"))
            ),
            DetachOutcome::Detached { was_running: false }
        );
        assert_eq!(
            supervisor.detach_process_domain_result(
                "fixture",
                &ProcessDiagnostics::operation(supervisor.router().logger(), "detach", Some("fixture"))
            ),
            DetachOutcome::UnknownDomain
        );
        assert!(supervisor.inner.control("fixture").is_none());
        assert!(
            supervisor.inner.lock_operation("fixture", &original).is_none()
        );
        let replacement = supervisor.inner.ensure(&spec).unwrap();
        assert!(
            supervisor.inner.lock_operation("fixture", &original).is_none()
        );
        assert!(
            supervisor.inner.lock_operation("fixture", &replacement).is_some()
        );
    }

    /// Windows 命名管道可用文件 API 打开；Unix domain socket 必须 connect()。
    const IPC_HOLD: &str = r#"import os,sys,time
if sys.platform == "win32":
    r = open(os.environ["ATELIER_IPC_IN"], "rb", buffering=0)
    w = open(os.environ["ATELIER_IPC_OUT"], "wb", buffering=0)
else:
    import socket
    def _o(n, m):
        s = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
        s.connect(os.environ[n])
        return s.makefile(m, buffering=0)
    r = _o("ATELIER_IPC_IN", "rb")
    w = _o("ATELIER_IPC_OUT", "wb")
time.sleep(30)
"#;

    // Hold a real worker join after kill/wait. This makes the previously racy
    // process.take -> terminate gap observable without sleeps or test-only hooks.
    fn check_cleanup(mode: &str) {
        let kernel = crate::AtelierKernel::new_in_memory().unwrap();
        let spec: DomainProcessSpec = serde_json::from_value(json!({
            "domain_id":"reaping", "command":"python3",
            "args":["-c", IPC_HOLD],
            "auto_restart": mode == "automatic", "restart_delay_ms": 0
        }))
        .unwrap();
        let supervisor = kernel.supervisor().clone();
        let observer = kernel.attach_domain("observer");
        let pid = supervisor.spawn_process_domain(spec).unwrap();
        let control = supervisor.inner.control("reaping").unwrap();
        let (entered_tx, entered_rx) = mpsc::channel();
        let (release_tx, release_rx) = mpsc::channel();
        {
            let mut state = control.state.lock();
            let process = state.process.as_mut().unwrap();
            let stop = process.stop.clone();
            process.workers.push(thread::spawn(move || {
                while !stop.load(Ordering::Acquire) {
                    thread::yield_now();
                }
                let _ = entered_tx.send(());
                let _ = release_rx.recv();
            }));
        }
        let action = if matches!(mode, "stop" | "restart" | "detach") {
            let supervisor = supervisor.clone();
            let detach = mode == "detach";
            let restart = mode == "restart";
            Some(thread::spawn(move || {
                if restart {
                    supervisor.respawn_domain("reaping").map(Some)
                } else if detach {
                    assert!(supervisor.detach_process_domain("reaping"));
                    Ok(None)
                } else {
                    assert!(supervisor.stop_process_domain("reaping"));
                    Ok(None)
                }
            }))
        } else {
            supervisor.inner.router.mark_domain_faulted_for_instance(
                "reaping",
                None,
                "controlled cleanup regression",
            );
            None
        };
        let entered = entered_rx.recv_timeout(Duration::from_secs(5));
        // A stuck query must fail this test rather than trapping it behind a held lifecycle lock.
        let query = supervisor.clone();
        let (answer_tx, answer_rx) = mpsc::channel();
        let reader = thread::spawn(move || {
            let pid = query.get_pid("reaping");
            let ids = observer.send(
                vec!["kernel.runtime".into()],
                "QueryRuntime",
                json!({}),
                json!({}),
            );
            let runtime_ok = crate::receipt_fixture::terminal(&observer, Some(&ids[0])).status
                == crate::core::protocol::ContractStatus::Completed;
            let _ = answer_tx.send((pid, runtime_ok));
        });
        let answer = answer_rx.recv_timeout(Duration::from_secs(1));
        let state_available = control.state.try_lock().is_some();
        let control_registered = supervisor.inner.is_current("reaping", &control);
        release_tx.send(()).unwrap(); // Release before any assertion, even on the broken implementation.
        reader.join().unwrap();
        let new_pid = action.and_then(|a| a.join().unwrap().unwrap());
        assert!(
            entered.is_ok(),
            "cleanup did not reach the controlled worker"
        );
        assert_eq!(
            answer.unwrap(),
            (Some(pid), true),
            "PID disappeared before cleanup completed"
        );
        assert!(state_available, "cleanup held the public state lock");
        let deadline = Instant::now() + Duration::from_secs(5);
        while supervisor.get_pid("reaping") == Some(pid) && Instant::now() < deadline {
            thread::sleep(Duration::from_millis(1));
        }
        let current = supervisor.get_pid("reaping");
        assert_ne!(current, Some(pid));
        if mode == "detach" {
            assert!(control_registered, "control retired before cleanup completed");
            assert!(supervisor.inner.control("reaping").is_none());
        }
        if mode == "stop" || mode == "fault" {
            assert_eq!(current, None);
        }
        if let Some(new_pid) = new_pid {
            assert_eq!(current, Some(new_pid));
        }
        if mode == "automatic" {
            while supervisor.get_pid("reaping").is_none() && Instant::now() < deadline {
                thread::sleep(Duration::from_millis(1));
            }
            assert!(supervisor.get_pid("reaping").is_some());
        }
        #[cfg(target_os = "linux")]
        assert!(!std::path::Path::new(&format!("/proc/{pid}")).exists());
    }
    #[test]
    fn endpoint_bind_failure_is_queryable_before_process_creation() {
        let kernel = crate::AtelierKernel::new_in_memory().unwrap();
        kernel.logger().set_console_enabled(false);
        let diagnostics = ProcessDiagnostics::operation(kernel.logger(), "attach", Some("fixture"));
        // Both OS adapters reject this address without allocating a process.
        let error = bind_process_endpoint("", &diagnostics).err().expect("invalid endpoint");
        kernel.logger().flush(Duration::from_secs(5)).unwrap();
        let id = diagnostics.id.to_string();
        let page = kernel.logger().query_logs_page(&crate::services::logs::logging::LogQuery {
            operation_id: Some(&id),
            ..Default::default()
        }).unwrap();
        assert_eq!(page.total, 1);
        let row = &page.logs[0];
        let identity = row.lifecycle.as_ref().unwrap();
        assert_eq!(identity.stage, "ipc_bind");
        assert_eq!((identity.pid, identity.generation), (None, None));
        assert_eq!(serde_json::from_str::<Value>(&row.message).unwrap()["error_chain"][0]["message"], error.to_string());
        println!("endpoint binding failure {}", serde_json::to_string(row).unwrap());
    }

    #[test]
    fn cleanup_wait_failure_returns_correlated_detach_receipt() {
        let kernel = Arc::new(crate::AtelierKernel::new_in_memory().unwrap());
        let supervisor = kernel.supervisor();
        let name = format!("diag-cleanup-{}", uuid::Uuid::new_v4().simple());
        let channel = crate::frontend::control::spawn(&kernel, &name, None).unwrap();
        let request = |body| crate::frontend::control::client::request(&name, None, body).unwrap();
        let started = request(json!({"op":"attach","spec":{
            "domain_id":"cleanup_probe","command":"python3","args":["-c", IPC_HOLD],
            "auto_restart":false
        }}));
        assert_eq!(started["ok"], true, "{started}");
        let control = supervisor.inner.control("cleanup_probe").unwrap();
        let generation = {
            let mut state = control.state.lock();
            let process = state.process.as_mut().unwrap();
            process.wait_failure = Some(std::io::Error::from(std::io::ErrorKind::PermissionDenied));
            process.instance_id
        };
        let failure = request(json!({"op":"detach","domain":"cleanup_probe"}));
        println!("detach cleanup failure {failure}");
        assert_eq!(failure["error"], "detach_failed");
        let diagnostics = &failure["diagnostics"];
        assert_eq!(diagnostics["pid"], started["data"]["pid"]);
        assert_eq!(diagnostics["generation"], generation);
        assert_ne!(diagnostics["operation_id"], started["data"]["operation_id"]);
        assert_eq!(diagnostics["stage"], "child_wait");
        assert_eq!(
            diagnostics["first_fault"]["details"]["error_chain"][0]["kind"],
            "PermissionDenied"
        );
        kernel.logger().flush(Duration::from_secs(5)).unwrap();
        let logs = kernel.logger().query_logs_page(&crate::services::logs::logging::LogQuery {
            operation_id: diagnostics["operation_id"].as_str(),
            ..Default::default()
        }).unwrap();
        assert_eq!(logs.logs.iter().filter(|row| row.lifecycle.as_ref().unwrap().stage == "child_wait").count(), 1);
        assert_eq!(
            request(json!({"op":"detach","domain":"cleanup_probe"}))["ok"],
            true
        );
        channel.close();
    }

    #[test]
    fn stopped_pid_remains_visible_until_cleanup_completes() {
        check_cleanup("stop");
    }
    #[test]
    fn detached_control_stays_registered_until_cleanup_completes() {
        check_cleanup("detach");
    }
    #[test]
    fn restarted_pid_remains_visible_until_cleanup_completes() {
        check_cleanup("restart");
    }
    #[test]
    fn faulted_pid_remains_visible_until_cleanup_completes() {
        check_cleanup("fault");
    }
    #[test]
    fn automatic_restart_waits_for_cleanup() {
        check_cleanup("automatic");
    }
}
