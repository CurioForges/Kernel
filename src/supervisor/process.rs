use super::config::DomainProcessSpec;
use super::job::DomainTree;
use crate::diag::process_diagnostics::{ProcessDiagnostics, io_error};
use crate::services::outbox::PipeSender;
use crate::services::ports::Forwarder;
use serde_json::json;
use std::net::SocketAddr;
use std::process::{Child, Command, ExitStatus};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, mpsc};
use std::thread;
use std::time::{Duration, Instant};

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

/// One owner for Child and all its workers. Workers never hold this owner or Child.
pub(super) struct ManagedProcess {
    pub(super) native_files: Option<crate::services::objects::native::View>,
    pub(super) instance_id: u64,
    pub(super) pid: u32,
    pub(super) child: Option<Child>,
    /// 整棵进程树的边界。孙进程不会随 `Child::kill` 消失，也不会松开继承的输出管道。
    tree: DomainTree,
    pub(super) diagnostics: Arc<ProcessDiagnostics>,
    #[cfg(test)]
    pub(super) wait_failure: Option<std::io::Error>,
    pub(super) exit_status: Option<std::process::ExitStatus>,
    cleanup_requested: Option<Arc<ProcessDiagnostics>>,
    pub(super) stop: Arc<AtomicBool>,
    pub(super) drain: Arc<AtomicBool>,
    pub(super) output: PipeSender,
    pub(super) workers: Vec<thread::JoinHandle<()>>,
    pub(super) output_workers: Vec<thread::JoinHandle<()>>,
    pub(super) output_stop: Arc<AtomicBool>,
    pub(super) app_ready: Arc<AtomicBool>,
    pub(super) pending_assembly: Option<(DomainProcessSpec, bool)>,
    pub(super) bindings: Vec<(Arc<Forwarder>, SocketAddr)>,
    pub(super) ingress_active: bool,
}

pub(super) struct ExitObservation {
    child: Option<std::io::Result<Option<ExitStatus>>>,
    output_failure: Option<String>,
    tx_finished: bool,
    pub(super) rx_finished: bool,
}

impl ExitObservation {
    pub(super) fn should_drain(&self) -> bool {
        !matches!(self.child, Some(Ok(None))) || self.tx_finished || self.output_failure.is_some()
    }
}

impl ManagedProcess {
    pub(super) fn new(
        generation: u64,
        pid: u32,
        child: Child,
        tree: DomainTree,
        diagnostics: Arc<ProcessDiagnostics>,
        output: PipeSender,
        bindings: Vec<(Arc<Forwarder>, SocketAddr)>,
    ) -> Self {
        Self {
            native_files: None,
            instance_id: generation,
            pid,
            child: Some(child),
            tree,
            diagnostics,
            #[cfg(test)]
            wait_failure: None,
            exit_status: None,
            cleanup_requested: None,
            stop: Arc::new(AtomicBool::new(false)),
            drain: Arc::new(AtomicBool::new(false)),
            output,
            workers: Vec::new(),
            output_workers: Vec::new(),
            output_stop: Arc::new(AtomicBool::new(false)),
            app_ready: Arc::new(AtomicBool::new(false)),
            pending_assembly: None,
            bindings,
            ingress_active: false,
        }
    }

    pub(super) fn exited(&mut self) -> bool {
        let exit = self.poll_exit();
        self.apply_exit(exit)
    }

    pub(super) fn poll_exit(&mut self) -> ExitObservation {
        ExitObservation {
            child: self.poll_child(),
            output_failure: self.output.failure(),
            tx_finished: self.workers.first().is_some_and(|w| w.is_finished()),
            rx_finished: self.workers.get(1).is_some_and(|w| w.is_finished()),
        }
    }

    pub(super) fn apply_exit(&mut self, exit: ExitObservation) -> bool {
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
        if self.exit_status.is_some()
            && self.pending_assembly.is_some()
            && !self.diagnostics.rx_connected()
            && let Some(worker) = self.workers.get(1)
        {
            cancel_worker(worker);
        }
        exit.rx_finished || self.workers.get(1).is_some_and(|w| w.is_finished())
    }

    pub(super) fn observe_exit(&mut self) -> bool {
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
            self.diagnostics
                .record("process_group_guard", failure, true);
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

    pub(super) fn terminate(&mut self) -> Option<std::io::Error> {
        self.terminate_for(None)
    }

    pub(super) fn terminate_for(
        &mut self,
        attempt: Option<&Arc<ProcessDiagnostics>>,
    ) -> Option<std::io::Error> {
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
                self.cleanup_requested
                    .get_or_insert_with(|| diagnostics.clone());
                diagnostics.record(
                    "cleanup_requested",
                    json!({"action":"terminate_tree"}),
                    false,
                );
                // 先拆整棵树：孙进程继承着 stdout/stderr 写端，只杀直系子进程的话
                // 下面的 worker.join() 会永远等不到 EOF，停了域却停不下来。
                if let Err(error) = self.tree.terminate() {
                    diagnostics.record_error("tree_terminate", &error, false);
                }
                #[cfg(not(target_os = "linux"))]
                if let Err(error) = child.kill() {
                    diagnostics.record("child_kill", io_error(&error), false);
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
                        diagnostics.record_error("child_wait", &error, attempt.is_some());
                        wait_error = Some(error);
                        break; // Preserve ownership for the supervisor's next cleanup attempt.
                    }
                }
            }
        }
        for worker in self.workers.drain(..) {
            if let Some(message) = join_worker_bounded(worker, self.pid) {
                diagnostics.record("worker_join", json!({"message": message}), false);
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
