//! Host entry points for submitting a single business message and waiting for its receipt.

use std::collections::HashMap;
use std::hash::{DefaultHasher, Hash, Hasher};
use std::io::{self, BufRead, BufReader, Read, Write};
use std::net::SocketAddr;
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, mpsc};
use std::thread;
use std::time::Duration;

use parking_lot::Mutex;
use percent_encoding::percent_decode_str;
use serde::Deserialize;
use serde_json::{Value, json};
use tiny_http::{Header, Method, Request, Response, Server};

use crate::edge::endpoint::{self, EndpointStream};
use crate::supervisor::MAX_IPC_FRAME;
use crate::{
    AtelierKernel, DomainPipeClient, DomainToKernelFrame, KernelToDomainFrame, MessageReceipt,
    OutboundMessage,
};

const ENVELOPE_TYPE: &str = "application/vnd.atelier.invoke+json";
const JSON_HEADER: (&str, &str) = ("Content-Type", "application/json");

#[derive(Deserialize)]
struct Envelope {
    message_type: String,
    #[serde(default = "empty_object")]
    params: Value,
    #[serde(default = "empty_object")]
    data: Value,
}

fn empty_object() -> Value {
    json!({})
}

fn outbound(
    target: String,
    handler: &str,
    body: &[u8],
    envelope: bool,
) -> serde_json::Result<OutboundMessage> {
    let Envelope {
        message_type,
        params,
        data,
    } = if envelope {
        serde_json::from_slice(body)?
    } else {
        Envelope {
            message_type: handler.to_owned(),
            params: empty_object(),
            data: serde_json::from_slice(body)?,
        }
    };
    Ok(OutboundMessage {
        seq: 0,
        targets: vec![target],
        delivery: None,
        message_type,
        params,
        data,
    })
}

struct Invocation {
    client: DomainPipeClient,
    submit: Mutex<()>,
    pending: Mutex<HashMap<u64, mpsc::Sender<MessageReceipt>>>,
    stopping: AtomicBool,
}

impl Invocation {
    fn call(&self, message: OutboundMessage) -> io::Result<MessageReceipt> {
        let [target] = message.targets.as_slice() else {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "expected one target",
            ));
        };
        // Public invocation addresses business handlers. Internal services also manage
        // the caller's domain identity, storage and supervised processes.
        let namespace = target.split('.').next().unwrap_or_default();
        if matches!(namespace, "kernel" | "web_ui") {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "expected a business handler",
            ));
        }
        let (tx, rx) = mpsc::channel();
        let seq;
        {
            // Allocate and submit together so concurrent callers enter the ledger in seq order.
            let _submit = self.submit.lock();
            let mut pending = self.pending.lock();
            if self.stopping.load(Ordering::Acquire) {
                return Err(unavailable());
            }
            seq = self.client.next_seq();
            pending.insert(seq, tx);
            drop(pending);
            let ids = self.client.send_with_seq(
                seq,
                message.targets,
                message.message_type,
                message.params,
                message.data,
            );
            if ids.is_empty() {
                self.pending.lock().remove(&seq);
                return Err(unavailable());
            }
        }
        rx.recv().map_err(|_| unavailable())
    }

    fn receive_receipts(&self) {
        while !self.stopping.load(Ordering::Acquire) {
            match self.client.recv_frame_timeout(Duration::from_millis(100)) {
                Ok(KernelToDomainFrame::Receipt(receipt)) if receipt.status.is_terminal() => {
                    if let Some(waiter) = self.pending.lock().remove(&receipt.seq) {
                        let _ = waiter.send(receipt);
                    }
                }
                Err(mpsc::RecvTimeoutError::Disconnected) => break,
                _ => {}
            }
        }
        self.stopping.store(true, Ordering::Release);
        self.pending.lock().clear();
    }
}

fn unavailable() -> io::Error {
    io::Error::new(
        io::ErrorKind::ConnectionAborted,
        "kernel invocation endpoint closed",
    )
}

fn ipc_path(db_path: impl AsRef<Path>) -> io::Result<String> {
    let mut hash = DefaultHasher::new();
    db_path.as_ref().canonicalize()?.hash(&mut hash);
    Ok(endpoint::endpoint_path(
        "invoke",
        &format!("{:016x}", hash.finish()),
    ))
}

/// The host owns one caller identity for both entry points.
pub struct InvocationHost {
    invocation: Arc<Invocation>,
    ipc_path: String,
    ipc_thread: Option<thread::JoinHandle<()>>,
    http: Option<Arc<Server>>,
}

impl InvocationHost {
    pub fn start(
        kernel: &AtelierKernel,
        db_path: impl AsRef<Path>,
        http_listen: Option<SocketAddr>,
    ) -> Result<Self, Box<dyn std::error::Error + Send + Sync>> {
        let ipc_path = ipc_path(db_path)?;
        let mut listener = endpoint::bind_local(&ipc_path)?;
        let http = http_listen.map(Server::http).transpose()?.map(Arc::new);
        let invocation = Arc::new(Invocation {
            client: kernel.attach_domain(&format!("invoke_{}", uuid::Uuid::new_v4().simple())),
            submit: Mutex::new(()),
            pending: Mutex::new(HashMap::new()),
            stopping: AtomicBool::new(false),
        });
        let receipts = invocation.clone();
        thread::spawn(move || receipts.receive_receipts());

        let ipc = invocation.clone();
        #[cfg(windows)]
        let path = ipc_path.clone();
        let ipc_thread = thread::spawn(move || {
            while !ipc.stopping.load(Ordering::Acquire) {
                let result = listener.accept();
                if ipc.stopping.load(Ordering::Acquire) {
                    break;
                }
                #[cfg(windows)]
                {
                    match endpoint::bind_local(&path) {
                        Ok(next) => listener = next,
                        Err(error) => {
                            eprintln!("[AtelierKernel] Invocation IPC listener: {error}");
                            break;
                        }
                    }
                }
                if let Ok(stream) = result {
                    let ipc = ipc.clone();
                    thread::spawn(move || {
                        let _ = serve_ipc(&ipc, stream);
                    });
                }
            }
        });

        if let Some(server) = http.clone() {
            let http = invocation.clone();
            println!(
                "[AtelierKernel] HTTP invocation listening on {}",
                server.server_addr()
            );
            thread::spawn(move || {
                while !http.stopping.load(Ordering::Acquire) {
                    let Ok(request) = server.recv() else { break };
                    let http = http.clone();
                    thread::spawn(move || serve_http(&http, request));
                }
            });
        }
        Ok(Self {
            invocation,
            ipc_path,
            ipc_thread: Some(ipc_thread),
            http,
        })
    }
}

impl Drop for InvocationHost {
    fn drop(&mut self) {
        self.invocation.stopping.store(true, Ordering::Release);
        if let Some(server) = &self.http {
            server.unblock();
        }
        if endpoint::connect(&self.ipc_path).is_ok()
            && let Some(listener) = self.ipc_thread.take()
        {
            let _ = listener.join();
        }
    }
}

fn read_frame<T: serde::de::DeserializeOwned>(stream: &mut impl Read) -> io::Result<T> {
    let mut line = Vec::new();
    BufReader::new(stream)
        .take(MAX_IPC_FRAME as u64)
        .read_until(b'\n', &mut line)?;
    if line.last() != Some(&b'\n') {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "incomplete invocation IPC frame",
        ));
    }
    serde_json::from_slice(&line).map_err(io::Error::other)
}

fn write_frame<T: serde::Serialize>(stream: &mut impl Write, frame: &T) -> io::Result<()> {
    let mut line = serde_json::to_vec(frame).map_err(io::Error::other)?;
    line.push(b'\n');
    if line.len() > MAX_IPC_FRAME {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "invocation IPC frame exceeds limit",
        ));
    }
    stream.write_all(&line)
}

fn serve_ipc(invocation: &Invocation, mut stream: EndpointStream) -> io::Result<()> {
    let DomainToKernelFrame::Send(message) = read_frame(&mut stream)? else {
        return Err(io::ErrorKind::InvalidData.into());
    };
    let receipt = invocation.call(message)?;
    write_frame(&mut stream, &KernelToDomainFrame::Receipt(receipt))?;
    stream.flush_response()
}

/// Connects to the running kernel's local endpoint and sends the standard IPC frame.
pub fn cli(
    db_path: impl AsRef<Path>,
    target: &str,
    body: &str,
    envelope: bool,
) -> Result<MessageReceipt, Box<dyn std::error::Error>> {
    let (_, handler) = crate::core::protocol::parse_target_address(target)
        .ok_or("expected a <domain>.<handler> address")?;
    let message = outbound(target.to_owned(), handler, body.as_bytes(), envelope)?;
    let path = ipc_path(db_path)?;
    let mut stream = endpoint::connect(&path).map_err(|error| {
        io::Error::new(
            error.kind(),
            format!("cannot connect to the running kernel at {path}: {error}"),
        )
    })?;
    write_frame(&mut stream, &DomainToKernelFrame::Send(message))?;
    let KernelToDomainFrame::Receipt(receipt) = read_frame(&mut stream)? else {
        return Err("expected a kernel receipt".into());
    };
    Ok(receipt)
}

fn serve_http(invocation: &Invocation, mut request: Request) {
    let (status, body) = match http_receipt(invocation, &mut request) {
        Ok(receipt) => (
            200,
            serde_json::to_vec(&receipt).expect("serialize kernel receipt"),
        ),
        Err((status, message)) => (status, json!({ "error": message }).to_string().into_bytes()),
    };
    let mut response = Response::from_data(body)
        .with_status_code(status)
        .with_header(Header::from_bytes(JSON_HEADER.0, JSON_HEADER.1).unwrap());
    if status == 405 {
        response.add_header(Header::from_bytes("Allow", "POST").unwrap());
    }
    let _ = request.respond(response);
}

fn http_receipt(
    invocation: &Invocation,
    request: &mut Request,
) -> Result<MessageReceipt, (u16, String)> {
    let path = request.url().split('?').next().unwrap_or_default();
    let mut parts = path.split('/');
    let (Some(""), Some("atelier"), Some(domain), Some(handler), None) = (
        parts.next(),
        parts.next(),
        parts.next(),
        parts.next(),
        parts.next(),
    ) else {
        return Err((404, "expected /atelier/<domain>/<handler>".into()));
    };
    if domain.is_empty() || handler.is_empty() {
        return Err((404, "expected /atelier/<domain>/<handler>".into()));
    }
    if request.method() != &Method::Post {
        return Err((405, "expected POST".into()));
    }
    let decode = |part| {
        percent_decode_str(part)
            .decode_utf8()
            .map(|value| value.into_owned())
            .map_err(|error| (400, error.to_string()))
    };
    let (domain, handler) = (decode(domain)?, decode(handler)?);
    let envelope = request.headers().iter().any(|header| {
        header.field.equiv("Content-Type")
            && header
                .value
                .as_str()
                .split(';')
                .next()
                .is_some_and(|value| value.trim().eq_ignore_ascii_case(ENVELOPE_TYPE))
    });
    let mut body = Vec::new();
    request
        .as_reader()
        .take(MAX_IPC_FRAME as u64 + 1)
        .read_to_end(&mut body)
        .map_err(|error| (400, error.to_string()))?;
    if body.len() > MAX_IPC_FRAME {
        return Err((413, "request body exceeds IPC frame limit".into()));
    }
    let message = outbound(format!("{domain}.{handler}"), &handler, &body, envelope)
        .map_err(|error| (400, error.to_string()))?;
    invocation.call(message).map_err(|error| {
        let status = match error.kind() {
            io::ErrorKind::PermissionDenied => 403,
            io::ErrorKind::InvalidInput => 400,
            _ => 503,
        };
        (status, error.to_string())
    })
}
