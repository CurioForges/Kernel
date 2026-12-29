//! 控制通道：内核**运行期**的域接入 / 移除 / 观测入口。
//!
//! 形态：命名端点（Windows `\\.\pipe\<name>` / Unix `AF_UNIX`）上的行分隔 JSON ——
//! 一行一个请求，一行一个响应，请求的 `id` 原样带回。
//!
//! 控制平面**不属于域**：不经过消息面、不占账本、不产生四阶段回执，直接调用
//! supervisor / router / observer（与已移除的内置 HTTP 观察台同一层次）。
//!
//! 它存在的理由：内核以**零域**启动后，这是任何时刻都可用（不需要 web 域先起来）
//! 的装配与观测入口；域清单不再由启动配置决定，而由外部逐条 `attach`。

pub mod client;

use std::io::{self, Read, Write};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, OnceLock};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use serde_json::{json, Value};

use crate::AtelierKernel;
use crate::core::protocol::DomainStatus;
use crate::diag::process_diagnostics::ProcessDiagnostics;
use crate::edge::endpoint::{ControlListener, ControlStream};
use crate::supervisor::{DetachOutcome, DomainSupervisor};
use crate::supervisor::config::{DomainProcessSpec, SupervisorError};

/// 单帧上限。超过即视为坏帧：拒绝没有 `\n` 的无限输入把内核内存吃光。
const MAX_FRAME_BYTES: usize = 4 * 1024 * 1024;

/// 单次管道读取的块大小。
const READ_CHUNK: usize = 8 * 1024;

/// 无 spec 滚动更新的默认超时（毫秒）。
const DEFAULT_UPDATE_TIMEOUT_MS: u64 = 5_000;

/// 内核接受第一条控制命令的时刻（`--control-pipe` 分支里初始化）。
static STARTED_AT: OnceLock<Instant> = OnceLock::new();

/// 与 [`STARTED_AT`] 对应的 RFC3339 时间戳，供 `hello` 回报。
static STARTED_ISO: OnceLock<String> = OnceLock::new();

/// Owns the control listener and its session workers.
pub struct ControlChannel {
    path: String,
    stop: Arc<AtomicBool>,
    listener: Option<JoinHandle<()>>,
}

impl ControlChannel {
    /// 端点路径（Windows 是 `\\.\pipe\<name>`，Unix 是 `/tmp/<name>.sock`）。
    pub fn path(&self) -> &str {
        &self.path
    }

    /// Stop accepting requests and wake pending transport I/O. Dispatched work
    /// still follows the supervisor's normal lifecycle and shutdown rules.
    pub fn stop(&self) {
        self.stop.store(true, Ordering::Release);
    }

    /// Stop the listener and wait for the session workers to finish.
    pub fn close(mut self) {
        self.stop();
        if let Some(listener) = self.listener.take() {
            let _ = listener.join();
        }
    }
}

impl Drop for ControlChannel {
    fn drop(&mut self) {
        self.stop();
    }
}

struct ControlHost {
    supervisor: Arc<DomainSupervisor>,
    observer: Arc<crate::services::observer::KernelObserver>,
    stop: Arc<AtomicBool>,
}

impl ControlHost {
    fn stopping(&self) -> bool {
        self.stop.load(Ordering::Acquire) || self.supervisor.is_shutting_down()
    }
}

/// 端点完整路径。`--control-pipe` 传的是**裸名字**（不含 `\\.\pipe\` 前缀），
/// 与域端点的命名风格一致，但名字由启动器生成（含随机后缀，避免多安装根冲突）。
fn pipe_path(name: &str) -> String {
    #[cfg(windows)]
    {
        format!(r"\\.\pipe\{name}")
    }
    #[cfg(unix)]
    {
        format!("/tmp/{name}.sock")
    }
}

/// Keep one listener available independently of active sessions. Workers hold
/// the services they call, so they cannot delay the kernel host's shutdown signal.
pub fn spawn(
    kernel: &Arc<AtelierKernel>,
    pipe_name: &str,
    token: Option<String>,
) -> io::Result<ControlChannel> {
    let path = pipe_path(pipe_name);
    let _ = STARTED_AT.set(Instant::now());
    let _ = STARTED_ISO.set(chrono::Utc::now().to_rfc3339());

    let listener = ControlListener::bind(&path)?;
    let stop = Arc::new(AtomicBool::new(false));
    let host = Arc::new(ControlHost {
        supervisor: Arc::clone(kernel.supervisor()),
        observer: Arc::clone(kernel.observer()),
        stop: Arc::clone(&stop),
    });
    let expected_token = token
        .filter(|token| !token.is_empty())
        .map(Arc::<str>::from);
    let listener = thread::Builder::new()
        .name("atelier-control".into())
        .spawn(move || accept_loop(listener, host, expected_token))?;

    Ok(ControlChannel {
        path,
        stop,
        listener: Some(listener),
    })
}

fn accept_loop(
    mut listener: ControlListener,
    host: Arc<ControlHost>,
    expected_token: Option<Arc<str>>,
) {
    let mut workers: Vec<JoinHandle<()>> = Vec::new();
    while !host.stopping() {
        let mut i = 0;
        while i < workers.len() {
            if workers[i].is_finished() {
                let _ = workers.swap_remove(i).join();
            } else {
                i += 1;
            }
        }
        match listener.accept(&|| host.stopping()) {
            Ok(stream) if !host.stopping() => {
                let host = Arc::clone(&host);
                let token = expected_token.clone();
                match thread::Builder::new()
                    .name("atelier-control-session".into())
                    .spawn(move || serve(stream, &host, token.as_deref()))
                {
                    Ok(worker) => workers.push(worker),
                    Err(error) => eprintln!("[ControlPipe] session spawn failed: {error}"),
                }
            }
            Err(error) if !host.stopping() => {
                eprintln!("[ControlPipe] accept failed: {error}");
                thread::sleep(Duration::from_millis(10));
            }
            _ => break,
        }
    }
    drop(listener);
    for worker in workers {
        let _ = worker.join();
    }
}

struct SessionIo<'a> {
    stream: ControlStream,
    host: &'a ControlHost,
}

impl Read for SessionIo<'_> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        self.stream.read(buf, &|| self.host.stopping())
    }
}

impl Write for SessionIo<'_> {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        self.stream.write(buf, &|| self.host.stopping())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

/// 一条连接的服务循环。返回即表示连接结束（对端关闭、坏帧、或内核停机）。
fn serve(stream: ControlStream, host: &ControlHost, expected_token: Option<&str>) {
    let mut stream = SessionIo { stream, host };
    let mut session = Session::new(expected_token);
    let mut buffer: Vec<u8> = Vec::new();

    while !host.stopping() {
        let line = match read_frame(&mut stream, &mut buffer) {
            Ok(Some(line)) => line,
            Ok(None) => return,
            Err(error) if error.kind() == io::ErrorKind::InvalidData => {
                // 超长帧：回一帧再断开，否则客户端只会看到静默。
                let _ = write_frame(
                    &mut stream,
                    &error_response(Value::Null, "invalid_frame", error.to_string()),
                );
                return;
            }
            Err(_) => return,
        };

        let request: Value = match serde_json::from_str(&line) {
            Ok(request) => request,
            Err(error) => {
                if write_frame(
                    &mut stream,
                    &error_response(Value::Null, "invalid_frame", error.to_string()),
                )
                .is_err()
                {
                    return;
                }
                continue;
            }
        };

        if host.stopping() {
            return;
        }

        let (response, next) = dispatch(host, &mut session, &request);
        if write_frame(&mut stream, &response).is_err() {
            return;
        }
        if next == Next::Close {
            return;
        }
    }
}

/// 读完一行。返回 `Ok(None)` 表示对端关闭；`InvalidData` 表示帧超过上限。
fn read_frame(
    stream: &mut impl Read,
    buffer: &mut Vec<u8>,
) -> io::Result<Option<String>> {
    loop {
        if let Some(position) = buffer.iter().position(|byte| *byte == b'\n') {
            let mut line: Vec<u8> = buffer.drain(..=position).collect();
            line.pop(); // 分隔用的 '\n'
            if line.last() == Some(&b'\r') {
                line.pop();
            }
            if line.iter().all(|byte| byte.is_ascii_whitespace()) {
                continue; // 空行不属于协议
            }
            return Ok(Some(String::from_utf8_lossy(&line).into_owned()));
        }
        if buffer.len() > MAX_FRAME_BYTES {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                format!("frame exceeds {MAX_FRAME_BYTES} bytes without a newline"),
            ));
        }
        let mut chunk = [0u8; READ_CHUNK];
        match stream.read(&mut chunk) {
            Ok(0) => return Ok(None),
            Ok(read) => buffer.extend_from_slice(&chunk[..read]),
            Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
            Err(error) if is_peer_closed(&error) => return Ok(None),
            Err(error) => return Err(error),
        }
    }
}

/// 对端关闭在 Windows 上是 `ERROR_BROKEN_PIPE`(109) / `ERROR_NO_DATA`(232)，
/// 不是 `Ok(0)` —— 必须显式识别，否则断线会被当成致命错误反复刷日志。
fn is_peer_closed(error: &io::Error) -> bool {
    matches!(
        error.kind(),
        io::ErrorKind::BrokenPipe
            | io::ErrorKind::UnexpectedEof
            | io::ErrorKind::ConnectionReset
            | io::ErrorKind::ConnectionAborted
    ) || matches!(error.raw_os_error(), Some(109 | 232))
}

fn write_frame(stream: &mut impl Write, frame: &Value) -> io::Result<()> {
    let mut encoded = serde_json::to_vec(frame).map_err(io::Error::other)?;
    encoded.push(b'\n');
    stream.write_all(&encoded)?;
    stream.flush()
}

/// 连接内的会话状态。令牌只在 `hello` 里比对一次，之后的帧沿用判定结果。
struct Session<'a> {
    expected_token: Option<&'a str>,
    authed: bool,
}

impl<'a> Session<'a> {
    fn new(expected_token: Option<&'a str>) -> Self {
        Self {
            expected_token,
            // 没有配置令牌（本机调试）时不设门槛。
            authed: expected_token.is_none(),
        }
    }
}

/// 处理完当前帧之后连接的走向。
#[derive(Clone, Copy, PartialEq, Eq)]
enum Next {
    Continue,
    Close,
}

fn dispatch(host: &ControlHost, session: &mut Session, request: &Value) -> (Value, Next) {
    let Some(id) = request.get("id").cloned() else {
        return (
            error_response(
                Value::Null,
                "invalid_frame",
                "every request needs an \"id\" correlation field",
            ),
            Next::Continue,
        );
    };
    let Some(op) = request.get("op").and_then(Value::as_str) else {
        return (
            error_response(id, "invalid_frame", "every request needs a string \"op\" field"),
            Next::Continue,
        );
    };

    if op == "hello" {
        if let Some(expected) = session.expected_token {
            if request.get("token").and_then(Value::as_str) != Some(expected) {
                session.authed = false;
                return (
                    error_response(id, "unauthorized", "control token mismatch"),
                    Next::Close,
                );
            }
        }
        session.authed = true;
        return (ok_response(id, hello_payload()), Next::Continue);
    }

    if !session.authed {
        return (
            error_response(id, "unauthorized", "call `hello` with a valid token first"),
            Next::Close,
        );
    }

    match op {
        "ping" => (
            ok_response(id, json!({ "pong": true, "uptime_ms": uptime_ms() })),
            Next::Continue,
        ),
        "attach" | "detach" | "update" => {
            let (operation, domain) = match op {
                "attach" => ("attach", request["spec"]["domain_id"].as_str()),
                "detach" => ("detach", request["domain"].as_str()),
                _ => ("update", request["domain"].as_str()),
            };
            let diagnostics = ProcessDiagnostics::operation(host.supervisor.router().logger(), operation, domain);
            let (mut response, next) = match operation {
                "attach" => attach(&host.supervisor, id, request, &diagnostics),
                "detach" => detach(&host.supervisor, id, request, &diagnostics),
                _ => update(&host.supervisor, id, request, &diagnostics),
            };
            if response["ok"] == true {
                response["data"]["operation_id"] = json!(diagnostics.id);
            } else {
                if !diagnostics.has_fault() {
                    let stage = match response["error"].as_str() {
                        Some("invalid_spec" | "invalid_frame") => "validation",
                        Some("already_attached" | "unknown_domain") => "domain_lookup",
                        Some("shutting_down") => "shutdown",
                        _ => "lifecycle_operation",
                    };
                    diagnostics.record(stage, json!({"message":response["message"]}), true);
                }
                response["diagnostics"] = diagnostics.receipt(true);
            }
            (response, next)
        }
        "list" => (
            ok_response(id, list_domains(&host.supervisor)),
            Next::Continue,
        ),
        "snapshot" => match request.get("domain") {
            None => (ok_response(id, snapshot(host)), Next::Continue),
            Some(Value::String(domain)) => {
                let data =
                    host.supervisor.inspect_domain(domain, |state| {
                        state.map(|state| json!({
                        "domain_id":domain, "pid":state.pid(),
                        "status":status_value(host.supervisor.router().domain_status(domain)),
                        "restarts":state.restart_count(),
                        "operation_id":state.operation_id(),
                    }))
                    });
                let response = match data {
                    Some(data) => ok_response(id, data),
                    None => {
                        error_response(id, "unknown_domain", format!("no such domain {domain:?}"))
                    }
                };
                (response, Next::Continue)
            }
            Some(_) => (
                error_response(id, "invalid_frame", "snapshot domain must be a string"),
                Next::Continue,
            ),
        },
        "handlers" => {
            let result = host.supervisor.router().query_handlers(request);
            let response = match result {
                Ok(data) => ok_response(id, data),
                Err(code) => error_response(id, code, crate::handler_discovery::error_message(code)),
            };
            (response, Next::Continue)
        }
        _ => (
            error_response(
                id,
                "unknown_op",
                format!("unsupported control op {op:?}; expected hello|attach|detach|update|list|snapshot|handlers|ping"),
            ),
            Next::Continue,
        ),
    }
}

fn attach(
    supervisor: &DomainSupervisor,
    id: Value,
    request: &Value,
    diagnostics: &Arc<ProcessDiagnostics>,
) -> (Value, Next) {
    if supervisor.is_shutting_down() {
        return (
            error_response(id, "shutting_down", "kernel is shutting down"),
            Next::Continue,
        );
    }
    let Some(raw) = request.get("spec") else {
        return (
            error_response(id, "invalid_spec", "attach requires a \"spec\" object"),
            Next::Continue,
        );
    };
    let spec: DomainProcessSpec = match serde_json::from_value(raw.clone()) {
        Ok(spec) => spec,
        Err(_) => {
            return (
                error_response(
                    id,
                    "invalid_spec",
                    "\"spec\" does not match DomainProcessSpec",
                ),
                Next::Continue,
            )
        }
    };
    let domain = spec.domain_id.clone();
    match supervisor.attach_process_domain(spec, diagnostics) {
        Ok(None) => (
            error_response(
                id,
                "already_attached",
                format!("domain {domain:?} is already running; use `update` to replace it"),
            ),
            Next::Continue,
        ),
        Ok(Some(pid)) => (
            ok_response(id, json!({ "domain": domain, "pid": pid, "assembly_status": "pending" })),
            Next::Continue,
        ),
        Err(error) => {
            if !diagnostics.has_fault() && spec_or_lifecycle_code(&error, "spawn_failed") != "invalid_spec" {
                diagnostics.record_error("launch", &error, true);
            }
            (
                error_response(id, spec_or_lifecycle_code(&error, "spawn_failed"), error.to_string()),
                Next::Continue,
            )
        }
    }
}

fn detach(
    supervisor: &DomainSupervisor,
    id: Value,
    request: &Value,
    diagnostics: &Arc<ProcessDiagnostics>,
) -> (Value, Next) {
    let Some(domain) = request.get("domain").and_then(Value::as_str) else {
        return (
            error_response(id, "invalid_frame", "detach requires a string \"domain\" field"),
            Next::Continue,
        );
    };
    let outcome = supervisor.detach_process_domain_result(domain, diagnostics);
    (detach_response(id, domain, outcome), Next::Continue)
}

fn detach_response(id: Value, domain: &str, outcome: DetachOutcome) -> Value {
    match outcome {
        DetachOutcome::UnknownDomain => {
            error_response(id, "unknown_domain", format!("no such domain {domain:?}"))
        }
        DetachOutcome::CleanupIncomplete => error_response(
            id,
            "detach_failed",
            format!("domain {domain:?} is still registered because process cleanup is incomplete"),
        ),
        DetachOutcome::AssemblyPersistenceFailed => error_response(
            id, "assembly_persistence_failed",
            format!("domain {domain:?} is stopped and still registered; detach may be retried"),
        ),
        DetachOutcome::AssemblyOutcomeUnknown => error_response(
            id, "assembly_outcome_unknown",
            format!("durable assembly for domain {domain:?} is uncertain; restart the kernel"),
        ),
        DetachOutcome::Detached { was_running } => {
            ok_response(id, json!({ "domain": domain, "was_running": was_running }))
        }
    }
}

fn update(
    supervisor: &DomainSupervisor,
    id: Value,
    request: &Value,
    diagnostics: &Arc<ProcessDiagnostics>,
) -> (Value, Next) {
    let Some(domain) = request.get("domain").and_then(Value::as_str) else {
        return (
            error_response(id, "invalid_frame", "update requires a string \"domain\" field"),
            Next::Continue,
        );
    };
    let spec = match request.get("spec") {
        None | Some(Value::Null) => None,
        Some(raw) => match serde_json::from_value::<DomainProcessSpec>(raw.clone()) {
            Ok(mut spec) => {
                if spec.domain_id.is_empty() {
                    spec.domain_id = domain.to_string();
                }
                if spec.domain_id != domain {
                    return (
                        error_response(
                            id,
                            "invalid_spec",
                            format!(
                                "spec.domain_id {:?} does not match the updated domain {domain:?}",
                                spec.domain_id
                            ),
                        ),
                        Next::Continue,
                    );
                }
                Some(spec)
            }
            Err(_) => {
                return (
                    error_response(
                        id,
                        "invalid_spec",
                    "\"spec\" does not match DomainProcessSpec",
                    ),
                    Next::Continue,
                )
            }
        },
    };

    let timeout_ms = request
        .get("timeout_ms")
        .and_then(Value::as_u64)
        .unwrap_or(DEFAULT_UPDATE_TIMEOUT_MS);

    match supervisor.update_operation(domain, spec, Duration::from_millis(timeout_ms), diagnostics)
    {
        Ok(result) => {
            let mut data = json!({
                "domain": result.domain_id,
                "status": result.status,
                "new_pid": result.new_pid,
                "old_pid": result.old_pid,
                "instance_id": result.instance_id,
            });
            if !result.association_warnings.is_empty() {
                data["association_warnings"] = json!(result.association_warnings);
            }
            (ok_response(id, data), Next::Continue)
        }
        Err(SupervisorError::UnknownDomainSpec(_)) => (
            error_response(id, "unknown_domain", format!("no such domain {domain:?}")),
            Next::Continue,
        ),
        Err(error) => {
            if !diagnostics.has_fault() && spec_or_lifecycle_code(&error, "update_failed") != "invalid_spec" {
                diagnostics.record_error("update_validation", &error, true);
            }
            (
                error_response(id, spec_or_lifecycle_code(&error, "update_failed"), error.to_string()),
                Next::Continue,
            )
        }
    }
}

fn spec_or_lifecycle_code(error: &SupervisorError, fallback: &'static str) -> &'static str {
    if matches!(error, SupervisorError::ConfigValidationFailed { .. }) {
        "invalid_spec"
    } else {
        error.assembly_code().unwrap_or(fallback)
    }
}

fn list_domains(supervisor: &DomainSupervisor) -> Value {
    let domains: Vec<_> = supervisor.managed_domain_ids().into_iter().filter_map(|id| {
        supervisor.inspect_domain(&id, |state| {
            let state = state?;
            Some(json!({
                "domain_id": id,
                "pid": state.pid(),
                "status": status_value(supervisor.router().domain_status(&id)),
                "restarts": state.restart_count(),
            }))
        })
    }).collect();
    json!({ "domains": domains })
}

fn snapshot(host: &ControlHost) -> Value {
    let supervisor = &host.supervisor;
    let router = supervisor.router();
    let ids = supervisor.managed_domain_ids();
    let mut routes = router.active_routes();
    routes.retain(|target| target.split_once('.').is_none_or(|(id, _)| {
        ids.binary_search_by(|managed| managed.as_str().cmp(id)).is_err()
    }));
    let domains: Vec<_> = ids.iter().filter_map(|id| {
        supervisor.inspect_domain(id, |state| {
            let state = state?;
            let (status, domain_routes) = router.domain_routes(id)
                .map_or((None, Vec::new()), |(status, routes)| (Some(status), routes));
            if status == Some(DomainStatus::Active) {
                routes.extend(domain_routes.iter().cloned());
            }
            Some(json!({
                "domain_id": id,
                "pid": state.pid(),
                "status": status_value(status),
                "restarts": state.restart_count(),
                "routes": domain_routes,
            }))
        })
    }).collect();
    routes.sort_unstable();

    let observer = &host.observer;
    json!({
        "domains": domains,
        "routes": routes,
        // These counters describe generation and enqueue of observation events.
        "messages": {
            "emitted": observer.emitted_total(),
            "dropped": observer.dropped_total(),
        },
        "uptime_ms": uptime_ms(),
    })
}
fn hello_payload() -> Value {
    json!({
        // 协议版本：帧格式或 op 语义不兼容变更时递增。
        "protocol": 1,
        "kernel_version": env!("CARGO_PKG_VERSION"),
        "pid": std::process::id(),
        "started_at": STARTED_ISO.get().map(String::as_str),
        "uptime_ms": uptime_ms(),
    })
}

fn status_value(status: Option<DomainStatus>) -> Value {
    match status {
        Some(status) => serde_json::to_value(status).unwrap_or(Value::Null),
        None => Value::Null,
    }
}

fn uptime_ms() -> u64 {
    STARTED_AT
        .get()
        .map_or(0, |started| started.elapsed().as_millis() as u64)
}


fn ok_response(id: Value, data: Value) -> Value {
    json!({ "id": id, "ok": true, "data": data })
}

fn error_response(id: Value, code: &str, message: impl Into<String>) -> Value {
    json!({ "id": id, "ok": false, "error": code, "message": message.into() })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn detach_response_reports_cleanup_incomplete_as_failure() {
        let reply = detach_response(json!(17), "fixture", DetachOutcome::CleanupIncomplete);
        assert_eq!(reply["id"], 17);
        assert_eq!(reply["ok"], false);
        assert_eq!(reply["error"], "detach_failed");
        assert!(reply.get("data").is_none());
    }
}
