use super::process::ManagedProcess;
use crate::core::protocol::LogRecord;
use crate::diag::process_diagnostics::{ProcessDiagnostics, io_error};
use crate::edge::endpoint::EndpointListener;
use crate::router::KernelRouter;
use crate::services::outbox::PipeReceiver;
use serde_json::json;
use std::process::{ChildStderr, ChildStdout};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Weak, mpsc};
use std::thread;
use std::time::Duration;

#[cfg(unix)]
unsafe extern "C" {
    fn fcntl(fd: std::os::raw::c_int, cmd: std::os::raw::c_int, ...) -> std::os::raw::c_int;
}

#[cfg(unix)]
pub(super) fn nonblocking<T: std::os::fd::AsRawFd>(io: &T) -> std::io::Result<()> {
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
pub(super) fn bind_process_endpoint(
    path: &str,
    diagnostics: &ProcessDiagnostics,
) -> std::io::Result<crate::edge::endpoint::EndpointListener> {
    crate::edge::endpoint::bind(path)
        .inspect_err(|error| diagnostics.record_error("ipc_bind", error, true))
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
            Err(error)
                if error.raw_os_error()
                    == Some(windows_sys::Win32::Foundation::ERROR_OPERATION_ABORTED as i32)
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
#[cfg(windows)]
use std::marker::Sized as Pollable;
#[cfg(unix)]
use std::os::fd::AsRawFd as Pollable;

// Retain the stop-check interval, but resume as soon as the socket is ready.
#[cfg(unix)]
fn wait_ready(io: &impl Pollable, events: libc::c_short) -> std::io::Result<()> {
    let mut pfd = libc::pollfd {
        fd: io.as_raw_fd(),
        events,
        revents: 0,
    };
    // SAFETY: the borrowed descriptor stays open throughout this one-element poll.
    if unsafe { libc::poll(&mut pfd, 1, 5) } < 0 {
        let error = std::io::Error::last_os_error();
        if error.kind() != std::io::ErrorKind::Interrupted {
            return Err(error);
        }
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
                        return Err(std::io::Error::other(
                            "domain transport ended after draining buffered frames",
                        ));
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
    let mut reader = DomainReader {
        input,
        stop,
        drain,
        drained: 0,
    };
    while let Some(parts) = wire::read(&mut reader)? {
        handle(parts)?;
    }
    Ok(())
}

pub(super) const MAX_DIAGNOSTIC_LINE: usize = 16 * 1024 * 1024;
const FAILURE_DRAIN_BYTES: usize = 16 * 1024 * 1024;

/// Only stdout/stderr use lossy, bounded line decoding.
pub(super) fn pump_lines_lossy(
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
pub(super) fn write_frame<W: std::io::Write + Pollable>(
    output: &mut W,
    frame: &crate::core::packet::Packet,
    stop: &AtomicBool,
) -> std::io::Result<()> {
    let prefix = wire::header(frame.envelope.len(), frame.body().len());
    for bytes in [
        &prefix[..],
        frame.envelope.as_bytes(),
        frame.body().as_bytes(),
    ] {
        write_section(output, bytes, stop)?;
    }
    output.flush()
}

fn write_section(
    output: &mut (impl std::io::Write + Pollable),
    bytes: &[u8],
    stop: &AtomicBool,
) -> std::io::Result<()> {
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

impl ManagedProcess {
    pub(super) fn start_transmit(
        &mut self,
        id: &str,
        in_listener: EndpointListener,
        inbox: PipeReceiver,
        delivery_router: Weak<KernelRouter>,
    ) -> std::io::Result<()> {
        let generation = self.instance_id;
        let stop = self.stop.clone();
        let drain = self.drain.clone();
        let diagnostics = self.diagnostics.clone();
        let output = self.output.clone();
        self.workers.push(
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
        Ok(())
    }

    pub(super) fn start_receive(
        &mut self,
        out_listener: EndpointListener,
        notify_assembly: bool,
        domain: String,
        weak: Weak<KernelRouter>,
        mut handle_frame: impl FnMut(
            wire::Parts,
            &str,
            &Weak<KernelRouter>,
            &ProcessDiagnostics,
            &AtomicBool,
        ) -> std::io::Result<()>
        + Send
        + 'static,
    ) -> std::io::Result<()> {
        let generation = self.instance_id;
        let stop = self.stop.clone();
        let drain = self.drain.clone();
        let diagnostics = self.diagnostics.clone();
        self.workers.push(
            thread::Builder::new()
                .name(format!("kernel-rx-{domain}-{generation}"))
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
                        handle_frame(parts, &domain, &weak, &diagnostics, &drain)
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
        Ok(())
    }

    pub(super) fn start_diagnostic_workers(
        &mut self,
        id: &str,
        stdout: Option<ChildStdout>,
        stderr: Option<ChildStderr>,
        router: &Arc<KernelRouter>,
    ) -> std::io::Result<()> {
        let generation = self.instance_id;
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
                let weak = Arc::downgrade(router);
                let stop = self.output_stop.clone();
                let domain = id.to_owned();
                let diagnostics = self.diagnostics.clone();
                self.output_workers.push(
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
    }
}
