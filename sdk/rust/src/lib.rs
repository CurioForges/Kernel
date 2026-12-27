//! Rust domain SDK. No dependency on kernel implementation internals.
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::{
    collections::{HashMap, HashSet},
    future::Future,
    io,
    pin::Pin,
    sync::{Arc, Mutex},
    time::Duration,
};
use tokio::{
    io::{AsyncBufReadExt, AsyncRead, AsyncWrite, AsyncWriteExt, BufReader},
    sync::{mpsc, oneshot, watch},
};

const MAX_IPC_FRAME: usize = 16 * 1024 * 1024;
// One serialized transport buffer; no business admission quota or drop-on-full policy.
const WRITE_BUFFER: usize = 1;
enum OutboundFrame {
    Json(Value),
    Encoded(Vec<u8>),
}

struct Outbound {
    frame: OutboundFrame,
    written: Option<oneshot::Sender<()>>,
}

impl Outbound {
    fn encode(&mut self) -> serde_json::Result<Vec<u8>> {
        let frame = match &mut self.frame {
            OutboundFrame::Json(frame) => frame,
            OutboundFrame::Encoded(bytes) => return Ok(std::mem::take(bytes)),
        };
        let mut bytes = serde_json::to_vec(&*frame)?;
        if bytes.len() + 1 > MAX_IPC_FRAME
            && matches!(frame["frame_type"].as_str(), Some("send" | "log"))
            && frame.as_object_mut().is_some_and(|fields| fields.remove("context").is_some())
        {
            bytes.clear();
            serde_json::to_writer(&mut bytes, &*frame)?;
        }
        let actual_bytes = bytes.len() + 1;
        if actual_bytes > MAX_IPC_FRAME
            && frame["frame_type"] == "receipt"
            && matches!(
                frame["status"].as_str(),
                Some("completed" | "execution_failed")
            )
        {
            frame["status"] = json!("execution_failed");
            frame["data"] = json!({
                "error": "response_too_large",
                "actual_bytes": actual_bytes,
                "limit_bytes": MAX_IPC_FRAME,
            });
            bytes.clear();
            serde_json::to_writer(&mut bytes, frame)?;
        }
        bytes.push(b'\n');
        Ok(bytes)
    }
}
type Result<T> = std::result::Result<T, DomainRequestError>;
type FutureResult = Pin<Box<dyn Future<Output = HandlerResult> + Send>>;
type Handler = Arc<dyn Fn(Message) -> FutureResult + Send + Sync>;
type Callback = Arc<dyn Fn(Value) + Send + Sync>;
pub type HandlerResult = std::result::Result<Value, DomainExecutionFailed>;

#[derive(Clone, Debug, PartialEq)]
pub struct DomainRequestError {
    pub status: String,
    pub data: Value,
    pub message_id: Option<String>,
}
impl DomainRequestError {
    fn local(status: &str, data: Value) -> Self {
        Self { status: status.into(), data, message_id: None }
    }
}
impl std::fmt::Display for DomainRequestError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}: {}", self.status, self.data)
    }
}
impl std::error::Error for DomainRequestError {}
#[derive(Clone, Debug)]
pub struct DomainExecutionFailed(pub Value);
impl From<DomainRequestError> for DomainExecutionFailed {
    fn from(e: DomainRequestError) -> Self {
        Self(json!({"status": e.status, "data": e.data, "message_id": e.message_id}))
    }
}
#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct Message {
    pub message_id: String,
    #[serde(default)] pub logical_id: String,
    pub target: String,
    pub message_type: String,
    pub source_domain: String,
    #[serde(default)] pub params: Value,
    #[serde(default)] pub data: Value,
    #[serde(default, skip_serializing_if = "Option::is_none")] pub session: Option<SessionContext>,
    #[serde(skip)] cancellation: Option<watch::Receiver<Option<Value>>>,
}

impl Message {
    /// Wait for the kernel to cancel this stream. None means the stream is unavailable.
    pub async fn wait_cancelled(&self) -> Option<Value> {
        let mut cancellation = self.cancellation.clone()?;
        let details = cancellation.wait_for(Option::is_some).await.ok()?;
        details.clone()
    }
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct SessionContext {
    pub session_id: String,
    pub opening: bool,
}

type ChunkConsumer<'a> = Box<dyn FnMut(Value) -> Pin<Box<dyn Future<Output = ()> + Send + 'a>> + Send + 'a>;

#[derive(Default)]
pub struct RequestOptions<'a> {
    pub timeout: Option<Duration>,
    session: Option<Value>,
    on_chunk: Option<ChunkConsumer<'a>>,
}

impl<'a> RequestOptions<'a> {
    pub fn in_session(mut self, session_id: impl Into<String>) -> Self {
        self.session = Some(json!({"operation": "call", "session_id": session_id.into()}));
        self
    }

    pub fn opening_session(mut self) -> Self {
        self.session = Some(json!({"operation": "open"}));
        self
    }

    pub fn on_chunk<F, Fut>(mut self, mut consume: F) -> Self
    where
        F: FnMut(Value) -> Fut + Send + 'a,
        Fut: Future<Output = ()> + Send + 'a,
    {
        self.on_chunk = Some(Box::new(move |value| Box::pin(consume(value))));
        self
    }
}

impl From<Option<Duration>> for RequestOptions<'_> {
    fn from(timeout: Option<Duration>) -> Self {
        Self { timeout, ..Self::default() }
    }
}
#[derive(Clone, Debug, Deserialize, Serialize, PartialEq)]
pub struct Receipt {
    pub message_id: String,
    pub target: String,
    pub status: String,
    #[serde(default)] pub data: Value,
    #[serde(default)] pub seq: Option<u64>,
    #[serde(flatten)] pub extra: HashMap<String, Value>,
}
fn terminal(status: &str) -> bool {
    matches!(status, "completed" | "execution_failed" | "target_invalid" | "contract_invalid" | "response_contract_invalid")
}
fn completed(r: Receipt) -> Result<Receipt> {
    if r.status == "completed" { Ok(r) } else {
        Err(DomainRequestError { status: r.status, data: r.data, message_id: Some(r.message_id) })
    }
}
#[derive(Clone, Debug, Default, Serialize)]
pub struct TransportStats {
    pub pending: usize,
    pub results: usize,
    pub orphans: usize,
    pub dropped_orphan_receipts: u64,
    pub local_backpressure: u64,
    pub unmatched_receipts: u64,
    pub malformed_frames: u64,
    pub unknown_statuses: u64,
    pub dropped_frames: u64,
    pub transport_closed: bool,
}
type SubmissionResult = Result<Vec<String>>;
type ReceiptResult = Result<Receipt>;
struct Submission {
    targets: Vec<String>,
    ids: HashMap<String, String>,
    tx: Option<watch::Sender<Option<SubmissionResult>>>,
}
struct Entry {
    target: String,
    tx: watch::Sender<Option<ReceiptResult>>,
    waiters: usize,
    consumed: bool,
    orphan: bool,
}

#[derive(Deserialize)]
struct StreamItem {
    index: u64,
    data: Value,
}

#[derive(Default)]
struct StreamProducer {
    next_index: tokio::sync::Mutex<u64>,
    cancellation: watch::Sender<Option<Value>>,
    credit: Mutex<Option<(u64, oneshot::Sender<()>)>>,
}

#[derive(Default)]
struct State {
    next_seq: u64,
    writer: Option<mpsc::Sender<Outbound>>,
    started: bool,
    closed: bool,
    pending: HashMap<u64, Submission>,
    orphans: usize,
    results: HashMap<String, Entry>,
    stream_consumers: HashMap<u64, mpsc::Sender<StreamItem>>,
    stream_producers: HashMap<String, Arc<StreamProducer>>,
    stats: TransportStats,
}
#[derive(Default)]
struct Handlers {
    callbacks: HashMap<String, Handler>,
    definitions: Vec<Value>,
}
struct Inner {
    id: String,
    state: Mutex<State>,
    handlers: Mutex<Handlers>,
    callbacks: Mutex<HashMap<String, Vec<Callback>>>,
    done: watch::Sender<bool>,
}
#[derive(Clone)]
pub struct AtelierDomain(Arc<Inner>);

struct SubmissionGuard { domain: AtelierDomain, seq: u64, returned_ids: bool }
impl Drop for SubmissionGuard {
    fn drop(&mut self) {
        let mut s = self.domain.0.state.lock().unwrap();
        let Some(mut submission) = s.pending.remove(&self.seq) else { return; };
        if self.returned_ids { return; }
        for id in submission.ids.values() {
            if let Some(entry) = s.results.get_mut(id) {
                entry.orphan = true;
                if entry.waiters == 0 && entry.tx.borrow().is_some() {
                    s.results.remove(id);
                }
            }
        }
        if submission.ids.len() < submission.targets.len() {
            submission.tx = None;
            s.pending.insert(self.seq, submission);
            s.orphans += 1;
        }
    }
}
struct WaitGuard { domain: AtelierDomain, id: String, observed: bool }
impl Drop for WaitGuard {
    fn drop(&mut self) {
        let mut s = self.domain.0.state.lock().unwrap();
        if let Some(e) = s.results.get_mut(&self.id) {
            e.waiters -= 1;
            e.consumed |= self.observed;
            if e.waiters == 0 && (e.consumed || (e.orphan && e.tx.borrow().is_some())) {
                s.results.remove(&self.id);
            }
        }
    }
}
struct RunGuard(AtelierDomain);
impl Drop for RunGuard {
    fn drop(&mut self) { self.0.close_transport("run ended", false); }
}

struct RequestGuard(AtelierDomain, String);
impl Drop for RequestGuard {
    fn drop(&mut self) {
        let _ = self.0.forget_result(&self.1);
    }
}

struct InvocationGuard {
    domain: AtelierDomain,
    seq: Option<u64>,
    terminal: bool,
}

struct InvocationSubmission<'a> {
    seq: Option<&'a mut Option<u64>>,
    chunks: Option<mpsc::Sender<StreamItem>>,
    session: Option<Value>,
}

impl Drop for InvocationGuard {
    fn drop(&mut self) {
        if let Some(seq) = self.seq {
            self.domain.0.state.lock().unwrap().stream_consumers.remove(&seq);
            if !self.terminal {
                if let Ok(runtime) = tokio::runtime::Handle::try_current() {
                    let domain = self.domain.clone();
                    runtime.spawn(async move {
                        let _ = domain.write_frame(json!({"frame_type": "cancel_invocation", "seq": seq})).await;
                    });
                }
            }
        }
    }
}
async fn wait_value<T: Clone>(mut rx: watch::Receiver<Option<Result<T>>>, timeout: Option<Duration>) -> Result<T> {
    let wait = async {
        loop {
            let value = rx.borrow().clone();
            if let Some(v) = value { return v; }
            if rx.changed().await.is_err() {
                return Err(DomainRequestError::local("transport_closed", json!({"submitted":true})));
            }
        }
    };
    match timeout {
        None => wait.await,
        Some(t) => tokio::time::timeout(t, wait).await.unwrap_or_else(|_| {
            Err(DomainRequestError::local("local_timeout", json!({"submitted":true})))
        }),
    }
}

impl AtelierDomain {
    /// Create a client for the given domain identity. The run methods connect its IPC transport.
    pub fn new(domain: impl Into<String>) -> Self {
        let (done, _) = watch::channel(false);
        Self(Arc::new(Inner {
            id: domain.into(),
            state: Mutex::new(State::default()),
            handlers: Mutex::new(Handlers::default()),
            callbacks: Mutex::new(HashMap::new()),
            done,
        }))
    }
    /// Return the domain identity supplied at construction.
    pub fn domain(&self) -> &str { &self.0.id }
    /// Store a handler callback and its contract for registration during startup.
    /// The handler name is inserted into the contract when it is a JSON object.
    /// HandlerResult supplies the completed data or an explicit execution failure.
    pub fn handler<F, Fut>(&self, name: &str, contract: Value, f: F)
    where F: Fn(Message) -> Fut + Send + Sync + 'static,
          Fut: Future<Output=HandlerResult> + Send + 'static {
        let h: Handler = Arc::new(move |msg| Box::pin(f(msg)));
        let mut definition = contract;
        if let Some(fields) = definition.as_object_mut() {
            fields.insert("name".into(), json!(name));
        }
        let mut handlers = self.0.handlers.lock().unwrap();
        handlers.definitions.push(definition);
        handlers.callbacks.insert(name.into(), h);
    }
    fn on(&self, kind: &str, f: impl Fn(Value) + Send + Sync + 'static) {
        self.0.callbacks.lock().unwrap().entry(kind.into()).or_default().push(Arc::new(f));
    }
    /// Append a local callback for incoming delivery receipts. Use wait_result for a specific outcome.
    pub fn on_receipt(&self, f: impl Fn(Value)+Send+Sync+'static) { self.on("receipt", f); }
    /// Append a local callback for live log and progress payloads. Use subscribe_logs to start delivery.
    pub fn on_log(&self, f: impl Fn(Value)+Send+Sync+'static) { self.on("log", f); }
    /// Append a local notification callback. Use subscribe_notify to start delivery.
    pub fn on_notify(&self, f: impl Fn(Value)+Send+Sync+'static) { self.on("notify", f); }
    /// Append a local observation callback. Set it before subscribing to receive the initial domain-state snapshot.
    pub fn on_observation(&self, f: impl Fn(Value)+Send+Sync+'static) { self.on("observation", f); }
    /// Register before subscribing. Callback futures run independently of frame receipt.
    pub fn on_domain_event<F, Fut>(&self, f: F)
    where
        F: Fn(Value) -> Fut + Send + Sync + 'static,
        Fut: Future<Output = ()> + Send + 'static,
    {
        self.on("domain_event", move |event| {
            tokio::spawn(f(event));
        });
    }
    /// Listen for this generation's Ready association result without blocking startup.
    pub fn on_ready_result(&self, f: impl Fn(Value) + Send + Sync + 'static) {
        self.on("ready_result", f);
    }
    /// Append a local telemetry callback. Use subscribe_telemetry to start delivery.
    pub fn on_telemetry(&self, f: impl Fn(Value)+Send+Sync+'static) { self.on("telemetry", f); }
    fn emit(&self, kind: &str, value: Value) {
        let callbacks = self.0.callbacks.lock().unwrap().get(kind).cloned().unwrap_or_default();
        for f in callbacks {
            let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| f(value.clone())));
        }
    }
    /// Snapshot local transport counters and the number of pending submissions, retained results and orphans.
    pub fn stats(&self) -> TransportStats {
        let s = self.0.state.lock().unwrap();
        let mut t = s.stats.clone();
        t.pending = s.pending.len() - s.orphans;
        t.orphans = s.orphans;
        t.results = s.results.len();
        t
    }
    fn reject_write(s: &mut State) -> DomainRequestError {
        s.stats.dropped_frames += 1;
        s.stats.local_backpressure += 1;
        DomainRequestError::local("local_backpressure", json!({"submitted":false,"reason":"sdk closed or not connected"}))
    }
    async fn write_permit(&self, timeout: Option<Duration>) -> Result<mpsc::OwnedPermit<Outbound>> {
        let writer = {
            let mut s = self.0.state.lock().unwrap();
            match s.writer.clone() {
                Some(tx) if !s.closed => tx,
                _ => return Err(Self::reject_write(&mut s)),
            }
        };
        let permit = match timeout {
            Some(t) => match tokio::time::timeout(t, writer.reserve_owned()).await {
                Ok(p) => p,
                Err(_) => return Err(DomainRequestError::local("local_timeout",json!({"submitted":false,"reason":"waiting for transport"}))),
            },
            None => writer.reserve_owned().await,
        };
        permit.map_err(|_|Self::reject_write(&mut self.0.state.lock().unwrap()))
    }
    async fn write_frame(&self, frame: Value) -> Result<()> {
        self.write_outbound(OutboundFrame::Json(frame)).await
    }

    async fn write_outbound(&self, frame: OutboundFrame) -> Result<()> {
        let permit = self.write_permit(None).await?;
        let (tx,rx)=oneshot::channel();
        {
            let mut s=self.0.state.lock().unwrap();
            if s.closed {return Err(Self::reject_write(&mut s));}
            permit.send(Outbound{frame,written:Some(tx)});
        }
        rx.await.map_err(|_|DomainRequestError::local("transport_closed",json!({"submitted":true,"reason":"frame not confirmed written"})))
    }
    /// Submit to one target and return its message ID after the initial receipt.
    /// None waits without a local deadline. A timeout after enqueue leaves delivery uncertain.
    /// Returns DomainRequestError on local transport rejection or timeout.
    pub async fn send(&self, target: &str, message_type: &str, params: Value, data: Value, timeout: Option<Duration>) -> Result<String> {
        Ok(self.send_many(&[target], message_type, params, data, timeout).await?.remove(0))
    }
    /// Return message IDs in deduplicated target order. An empty target list is invalid_request.
    /// The timeout covers both enqueue and initial receipts. None sets no deadline.
    pub async fn send_many(&self, targets: &[&str], message_type: &str, params: Value, data: Value, timeout: Option<Duration>) -> Result<Vec<String>> {
        self.submit(targets, message_type, params, data, timeout, None).await
    }

    async fn submit(
        &self,
        targets: &[&str],
        message_type: &str,
        params: Value,
        data: Value,
        timeout: Option<Duration>,
        invocation: Option<InvocationSubmission<'_>>,
    ) -> Result<Vec<String>> {
        let mut seen = HashSet::new();
        let names: Vec<_> = targets.iter().copied().filter(|target| seen.insert(*target))
            .map(str::to_owned).collect();
        if names.is_empty() {
            return Err(DomainRequestError::local("invalid_request", json!({"reason":"targets required"})));
        }
        let started=tokio::time::Instant::now();
        let permit=self.write_permit(timeout).await?;
        let (tx, rx) = watch::channel(None);
        let seq = {
            let mut s = self.0.state.lock().unwrap();
            if s.closed { return Err(Self::reject_write(&mut s)); }
            let seq = s.next_seq;
            s.next_seq += 1;
            let mut frame = json!({
                "frame_type": "send", "seq": seq, "targets": names,
                "message_type": message_type, "params": params, "data": data,
                "context": self.causal_context(),
            });
            if let Some(invocation) = invocation {
                if let Some(tracking) = invocation.seq {
                    *tracking = Some(seq);
                }
                if let Some(chunks) = invocation.chunks {
                    s.stream_consumers.insert(seq, chunks);
                    frame["accepts_stream"] = json!(true);
                }
                if let Some(session) = invocation.session {
                    frame["session"] = session;
                }
            }
            s.pending.insert(seq, Submission { targets:names, ids:HashMap::new(), tx:Some(tx) });
            permit.send(Outbound { frame: OutboundFrame::Json(frame), written: None });
            seq
        };
        let mut guard = SubmissionGuard { domain:self.clone(), seq, returned_ids:false };
        // Once queued, delivery may be uncertain on timeout. Never authorize a blind resend.
        let result = wait_value(rx, timeout.map(|t|t.saturating_sub(started.elapsed()))).await;
        guard.returned_ids = result.is_ok();
        result
    }
    /// Return the completed receipt or DomainRequestError for an unknown ID or failed terminal receipt.
    /// None sets no deadline. A local timeout keeps the result available for a later wait.
    pub async fn wait_result(&self, id: &str, timeout: Option<Duration>) -> Result<Receipt> {
        let rx = {
            let mut s = self.0.state.lock().unwrap();
            let e = s.results.get_mut(id).ok_or_else(|| DomainRequestError::local("unknown_message", json!({"message_id":id})))?;
            e.waiters += 1;
            e.tx.subscribe()
        };
        let mut guard = WaitGuard { domain:self.clone(), id:id.into(), observed:false };
        let r = wait_value(rx, timeout).await;
        guard.observed = !matches!(&r, Err(e) if e.status == "local_timeout");
        completed(r?)
    }
    /// Wait concurrently. Returns the receipt or error for each ID in input order.
    /// Each wait uses the same timeout. None sets no deadline.
    pub async fn wait_results(&self, ids: &[String], timeout: Option<Duration>) -> Vec<Result<Receipt>> {
        // Each wait starts together; preserve order and individual failure.
        let mut jobs = tokio::task::JoinSet::new();
        for (i,id) in ids.iter().enumerate() {
            let (d, id) = (self.clone(), id.clone());
            jobs.spawn(async move { (i,d.wait_result(&id, timeout).await) });
        }
        let mut out = vec![Err(DomainRequestError::local("local_wait_failed",json!({})));ids.len()];
        while let Some(result) = jobs.join_next().await {
            if let Ok((i,result)) = result { out[i] = result; }
        }
        out
    }
    /// Release a tracked result. Returns false for an untracked ID and result_in_use while a waiter holds it.
    pub fn forget_result(&self, id: &str) -> Result<bool> {
        let mut s = self.0.state.lock().unwrap();
        if s.results.get(id).is_some_and(|e| e.waiters > 0) {
            return Err(DomainRequestError::local("result_in_use", json!({"message_id":id})));
        }
        Ok(s.results.remove(id).is_some())
    }
    /// Submit and await the completed receipt. Consume its data directly under the processor contract.
    /// Releases its local result slot on exit.
    /// The supplied duration applies separately to submission and the terminal wait.
    /// Use send and wait_result separately when a later wait is needed after a local timeout.
    pub async fn request<'a>(
        &self, target: &str, message_type: &str, params: Value, data: Value,
        options: impl Into<RequestOptions<'a>>,
    ) -> Result<Receipt> {
        let RequestOptions { timeout, session, mut on_chunk } = options.into();
        let interaction = on_chunk.is_some() || session.as_ref().is_some_and(|s| s["operation"] != "close");
        let mut invocation = InvocationGuard { domain: self.clone(), seq: None, terminal: !interaction };
        let (chunks, mut increments) = match on_chunk {
            Some(_) => {
                let (tx, rx) = mpsc::channel(1);
                (Some(tx), Some(rx))
            }
            None => (None, None),
        };
        let id = self.submit(&[target], message_type, params, data, timeout, Some(InvocationSubmission {
            seq: interaction.then_some(&mut invocation.seq), chunks, session,
        })).await?.remove(0);
        let _request = RequestGuard(self.clone(), id.clone());
        let terminal = self.wait_result(&id, timeout);
        tokio::pin!(terminal);
        let result = if let (Some(consume), Some(rx)) = (&mut on_chunk, &mut increments) {
            loop {
                let item = tokio::select! {
                    biased;
                    result = &mut terminal => break result,
                    item = rx.recv() => match item {
                        Some(item) => item,
                        None => break terminal.await,
                    },
                };
                tokio::select! {
                    biased;
                    result = &mut terminal => break result,
                    () = consume(item.data) => {}
                }
                self.write_frame(json!({
                    "frame_type": "stream_credit", "message_id": id, "index": item.index,
                })).await?;
            }
        } else {
            terminal.await
        };
        invocation.terminal |= !matches!(&result, Err(error) if error.status == "local_timeout");
        result.map_err(|mut error| {
            if error.message_id.is_none() {
                error.message_id = Some(id.clone());
            }
            error
        })
    }

    /// Open a session and return the completed receipt containing its ID.
    pub async fn open_session(&self, target: &str, message_type: &str, params: Value, data: Value) -> Result<Receipt> {
        self.request(target, message_type, params, data, RequestOptions::default().opening_session()).await
    }

    /// Close the session. An already absent session returns a completed receipt.
    pub async fn close_session(&self, target: &str, session_id: &str) -> Result<Receipt> {
        let options = RequestOptions {
            session: Some(json!({"operation": "close", "session_id": session_id})),
            ..RequestOptions::default()
        };
        self.request(target, "SessionClose", json!({}), json!({}), options).await
    }

    /// Emit an increment from a streaming handler and wait for the caller to consume it.
    pub async fn emit_stream(
        &self, message_id: &str, data: Value,
    ) -> std::result::Result<(), DomainExecutionFailed> {
        let producer = self.0.state.lock().unwrap().stream_producers.get(message_id).cloned()
            .ok_or_else(|| DomainExecutionFailed(json!({"error": "no_active_result_stream"})))?;
        let mut index = producer.next_index.lock().await;
        let frame = json!({
            "frame_type": "stream_chunk", "message_id": message_id, "index": *index, "data": data,
        });
        let mut bytes = serde_json::to_vec(&frame).expect("serialize JSON stream item");
        bytes.push(b'\n');
        if bytes.len() > MAX_IPC_FRAME {
            return Err(DomainExecutionFailed(json!({
                "error": "response_too_large", "actual_bytes": bytes.len(), "limit_bytes": MAX_IPC_FRAME,
            })));
        }
        let (tx, rx) = oneshot::channel();
        {
            let mut credit = producer.credit.lock().unwrap();
            if let Some(details) = producer.cancellation.borrow().as_ref() {
                return Err(DomainExecutionFailed(details.clone()));
            }
            *credit = Some((*index, tx));
        }
        self.write_outbound(OutboundFrame::Encoded(bytes)).await?;
        if rx.await.is_err() {
            let details = producer.cancellation.borrow().clone()
                .unwrap_or_else(|| json!({"error": "stream_transport_closed"}));
            return Err(DomainExecutionFailed(details));
        }
        *index += 1;
        Ok(())
    }

    /// Write a receipt frame and await transport write confirmation. Returns a transport error if the frame cannot be written.
    pub async fn report_receipt(&self, id: &str, target: &str, status: &str, data: Value) -> Result<()> {
        self.write_frame(json!({"frame_type":"receipt","message_id":id,"target":target,"status":status,"data":data})).await
    }
    fn receive_receipt(&self, r: Receipt) {
        let mut s = self.0.state.lock().unwrap();
        if !terminal(&r.status) && !matches!(r.status.as_str(), "sent"|"received"|"started") {
            s.stats.unknown_statuses += 1; return;
        }
        let mut claimed = false;
        if let Some(seq) = r.seq {
            let mut orphan = false;
            let mut orphan_complete = false;
            if let Some(p) = s.pending.get_mut(&seq) {
                if p.targets.contains(&r.target) && !p.ids.contains_key(&r.target) {
                    p.ids.insert(r.target.clone(),r.message_id.clone());
                    claimed = true;
                    orphan = p.tx.is_none();
                    if p.ids.len() == p.targets.len() {
                        if let Some(tx) = &p.tx {
                            let ids = p.targets.iter().map(|target| p.ids[target].clone()).collect();
                            tx.send_replace(Some(Ok(ids)));
                        } else {
                            orphan_complete = true;
                        }
                    }
                }
            }
            if claimed {
                let (tx,_) = watch::channel(None);
                s.results.insert(r.message_id.clone(), Entry { target:r.target.clone(),tx,waiters:0,consumed:false,orphan });
            }
            if orphan_complete {
                s.pending.remove(&seq);
                s.orphans -= 1;
            }
        }
        if let Some(e) = s.results.get(&r.message_id) {
            if e.target == r.target && terminal(&r.status) && e.tx.borrow().is_none() {
                if e.orphan && e.waiters == 0 {
                    s.results.remove(&r.message_id);
                } else {
                    e.tx.send_replace(Some(Ok(r)));
                }
            }
        } else if !claimed {
            s.stats.unmatched_receipts += 1;
        }
    }
    fn close_transport(&self, reason: &str, failure: bool) {
        let mut s = self.0.state.lock().unwrap();
        if s.closed { return; }
        s.closed = true;
        s.stats.transport_closed = failure;
        s.writer.take();
        let err = DomainRequestError::local("transport_closed", json!({"submitted":true,"reason":reason}));
        for (_,p) in s.pending.drain() {
            if let Some(tx) = p.tx.filter(|tx| tx.borrow().is_none()) {
                tx.send_replace(Some(Err(err.clone())));
            }
        }
        s.orphans = 0;
        s.stream_consumers.clear();
        for (_, producer) in s.stream_producers.drain() {
            producer.credit.lock().unwrap().take();
        }
        for (_,e) in s.results.drain() {
            if e.tx.borrow().is_none() { e.tx.send_replace(Some(Err(err.clone()))); }
        }
        self.0.done.send_replace(true);
    }
    /// Close local transport, wake the run wait and fail outstanding submission and result waits.
    pub fn shutdown(&self) { self.close_transport("sdk closed", false); }
    fn handle_frame(&self, frame: Value) {
        if frame["frame_type"] == "ready_result" {
            if self.0.callbacks.lock().unwrap().contains_key("ready_result") {
                self.emit("ready_result", frame);
            } else if frame["association_status"] == "rejected" {
                eprintln!("Storage association declaration rejected: {}", frame["association_warnings"]);
            }
            return;
        }
        if frame["frame_type"] == "receipt" {
            match serde_json::from_value::<Receipt>(frame.clone()) {
                Ok(r) => { self.receive_receipt(r); self.emit("receipt",frame); }
                Err(_) => self.0.state.lock().unwrap().stats.malformed_frames += 1,
            }
            return;
        }
        if frame["frame_type"] == "stream_chunk" {
            let Some(seq) = frame["seq"].as_u64() else { return; };
            let mut state = self.0.state.lock().unwrap();
            if let Some(consumer) = state.stream_consumers.get(&seq) {
                match serde_json::from_value(frame) {
                    Ok(item) => { let _ = consumer.try_send(item); }
                    Err(_) => state.stats.malformed_frames += 1,
                }
            }
            return;
        }
        if frame["frame_type"] == "stream_credit" {
            let state = self.0.state.lock().unwrap();
            if let Some(producer) = frame["message_id"].as_str().and_then(|id| state.stream_producers.get(id)) {
                let mut credit = producer.credit.lock().unwrap();
                if credit.as_ref().is_some_and(|(index, _)| Some(*index) == frame["index"].as_u64()) {
                    if let Some((_, tx)) = credit.take() {
                        let _ = tx.send(());
                    }
                }
            }
            return;
        }
        if frame["frame_type"] == "cancel_invocation" {
            let state = self.0.state.lock().unwrap();
            if let Some(producer) = frame["message_id"].as_str().and_then(|id| state.stream_producers.get(id)) {
                let mut credit = producer.credit.lock().unwrap();
                producer.cancellation.send_replace(Some(json!({"error": "stream_cancelled", "cause": frame["cause"]})));
                credit.take();
            }
            return;
        }
        if frame["frame_type"] != "deliver" {
            return;
        }
        let kind = match (frame["target"].as_str(), frame["message_type"].as_str()) {
            (Some("kernel.logger"), Some("LogEvent")) => Some("log"),
            (Some("kernel.notify"), Some("NotifyEvent")) => Some("notify"),
            (Some("kernel.observer"), Some("ObservationEvent" | "KernelStats")) => Some("observation"),
            (Some("kernel.events"), Some("DomainEvent")) => Some("domain_event"),
            (Some("kernel.telemetry"), Some("TelemetryEvent")) => Some("telemetry"),
            _ => None,
        };
        if let Some(kind) = kind {
            let data = &frame["data"];
            self.emit(kind, data.clone());
            return;
        }
        let streaming = frame["result_mode"] == "stream";
        let mut msg: Message = match serde_json::from_value(frame) {
            Ok(m) => m,
            Err(_) => { self.0.state.lock().unwrap().stats.malformed_frames += 1; return; }
        };
        let name = msg.target.split_once('.').map(|(_,n)|n).unwrap_or("");
        let h = self.0.handlers.lock().unwrap().callbacks.get(name).cloned();
        let Some(h) = h else {
            let d=self.clone();
            tokio::spawn(async move {let _=d.report_receipt(&msg.message_id,&msg.target,"target_invalid",json!({"error":"unknown handler"})).await;});
            return;
        };
        let domain = self.clone();
        if streaming {
            let producer = Arc::new(StreamProducer::default());
            msg.cancellation = Some(producer.cancellation.subscribe());
            self.0.state.lock().unwrap().stream_producers.insert(msg.message_id.clone(), producer);
        }
        tokio::spawn(async move {
            let (id,target) = (msg.message_id.clone(),msg.target.clone());
            if domain.report_receipt(&id,&target,"received",json!({})).await.is_err()
                || domain.report_receipt(&id,&target,"started",json!({})).await.is_err()
            {
                if streaming {
                    domain.0.state.lock().unwrap().stream_producers.remove(&id);
                }
                return;
            }
            let (status,data) = match domain.run_handler(h, msg).await {
                Ok(Ok(data)) => ("completed",data),
                Ok(Err(DomainExecutionFailed(data))) => ("execution_failed",data),
                Err(e) => ("execution_failed",json!({"error":"handler_exception","reason":e.to_string()})),
            };
            if streaming {
                domain.0.state.lock().unwrap().stream_producers.remove(&id);
            }
            let _ = domain.report_receipt(&id,&target,status,data).await;
        });
    }
    fn attach<R,W>(&self, reader:R, mut writer:W) -> Result<()>
    where R: AsyncRead + Unpin + Send + 'static, W: AsyncWrite + Unpin + Send + 'static {
        let (tx,mut rx) = mpsc::channel::<Outbound>(WRITE_BUFFER);
        {
            let mut s = self.0.state.lock().unwrap();
            if s.closed || s.started {
                return Err(DomainRequestError::local("local_backpressure",json!({"submitted":false,"reason":"already run or closed"})));
            }
            s.started = true;
            s.writer = Some(tx);
        }
        let d = self.clone();
        let mut stop = self.0.done.subscribe();
        tokio::spawn(async move {
            while !*stop.borrow() {
                tokio::select! {
                    _ = stop.changed() => break,
                    value = rx.recv() => {
                        let Some(mut outbound) = value else { break; };
                        let bytes = match outbound.encode() {
                            Ok(v) => v, Err(e) => { d.0.state.lock().unwrap().stats.dropped_frames+=1; d.close_transport(&e.to_string(),true); break; }
                        };
                        let write = async { writer.write_all(&bytes).await?; writer.flush().await };
                        let result=tokio::select! {
                            biased;
                            _ = stop.changed() => None,
                            r = write => Some(r),
                        };
                        match result {
                            Some(Ok(())) => if let Some(tx)=outbound.written {let _=tx.send(());},
                            other => {
                                d.0.state.lock().unwrap().stats.dropped_frames+=1;
                                if let Some(Err(e))=other {d.close_transport(&e.to_string(),true);}
                                break;
                            }
                        }
                    }
                }
            }
            rx.close();
            let mut dropped=0;
            while rx.try_recv().is_ok(){dropped+=1;}
            d.0.state.lock().unwrap().stats.dropped_frames+=dropped;
            // Dropping the writer cancels the OS endpoint and wakes reserve waiters.
        });
        let d = self.clone();
        let mut stop = self.0.done.subscribe();
        tokio::spawn(async move {
            let mut reader = BufReader::new(reader);
            let mut bytes = Vec::new();
            while !*stop.borrow() {
                bytes.clear();
                let read = tokio::select! { _ = stop.changed() => break, r = reader.read_until(b'\n', &mut bytes) => r };
                match read {
                    Ok(0) => { d.close_transport("read stream closed",true); break; }
                    Ok(_) => {
                        if bytes.last()!=Some(&b'\n') {
                            d.0.state.lock().unwrap().stats.malformed_frames += 1;
                            d.close_transport("truncated JSON line",true);
                            break;
                        }
                        if bytes.iter().all(|b| b.is_ascii_whitespace()) { continue; }
                        match serde_json::from_slice::<Value>(&bytes) {
                            Ok(v) if v.is_object() => d.handle_frame(v),
                            _ => d.0.state.lock().unwrap().stats.malformed_frames += 1,
                        }
                    }
                    Err(e) => { d.close_transport(&e.to_string(),true); break; }
                }
            }
        });
        Ok(())
    }
    /// Read managed backend addresses by binding name. Absent or invalid JSON defaults to an empty object.
    pub fn bindings(&self) -> Value {
        std::env::var("ATELIER_PORT_BINDINGS").ok().and_then(|s| serde_json::from_str(&s).ok()).unwrap_or_else(||json!({}))
    }
    /// Connect IPC, register handlers and report readiness with no custom hooks.
    /// Wait for shutdown or transport failure. Startup and transport failures return errors.
    pub async fn run(&self) -> Result<()> {
        self.run_with(||async { Ok(()) }, ||async { Ok(()) }).await
    }
    /// Run with on_start after registration and before readiness. Await on_close
    /// when the run wait ends. Hook errors are propagated to the caller.
    pub async fn run_with<S,SF,C,CF>(&self,on_start:S,on_close:C) -> Result<()>
    where S:FnOnce()->SF, SF:Future<Output=Result<()>>, C:FnOnce()->CF, CF:Future<Output=Result<()>> {
        self.run_startup(None, on_start, on_close).await
    }
    /// Run with the same hooks as run_with and include the storage declarations
    /// in the ready frame. The kernel evaluates the declarations at readiness.
    pub async fn run_with_associations<S, SF, C, CF>(
        &self, storage_associations: &[StorageAssociationDeclaration], on_start: S, on_close: C,
    ) -> Result<()>
    where S:FnOnce()->SF, SF:Future<Output=Result<()>>, C:FnOnce()->CF, CF:Future<Output=Result<()>> {
        self.run_startup(Some(storage_associations), on_start, on_close).await
    }
    async fn run_startup<S, SF, C, CF>(
        &self, storage_associations: Option<&[StorageAssociationDeclaration]>, on_start: S, on_close: C,
    ) -> Result<()>
    where S:FnOnce()->SF, SF:Future<Output=Result<()>>, C:FnOnce()->CF, CF:Future<Output=Result<()>> {
        let (r,w) = connect().await.map_err(|e| DomainRequestError::local("transport_closed",json!({"reason":e.to_string(),"submitted":false})))?;
        self.attach(r,w)?;
        let _guard = RunGuard(self.clone());
        let handlers = self.0.handlers.lock().unwrap().definitions.clone();
        if let Err(error) = self.request("kernel.registry", "RegisterHandlers", json!({"handlers": handlers}), json!({}), None).await {
            let _ = self.write_frame(json!({"frame_type":"ready","error":format!("handler registration: {error}")})).await;
            return Err(error);
        }
        if let Err(e) = on_start().await {
            let _ = self.write_frame(json!({"frame_type":"ready","error":e.to_string()})).await;
            return Err(e);
        }
        let mut ready = json!({"frame_type":"ready"});
        if let Some(storage_associations) = storage_associations {
            ready["storage_associations"] = json!(storage_associations);
        }
        self.write_frame(ready).await?;
        let mut done = self.0.done.subscribe();
        while !*done.borrow() { if done.changed().await.is_err() { break; } }
        on_close().await?;
        if self.stats().transport_closed {
            Err(DomainRequestError::local("transport_closed",json!({"reason":"IPC terminated"})))
        } else { Ok(()) }
    }
}

#[cfg(unix)]
async fn connect() -> io::Result<(impl AsyncRead+Unpin+Send+'static, impl AsyncWrite+Unpin+Send+'static)> {
    use tokio::net::UnixStream;
    let input = std::env::var_os("ATELIER_IPC_IN").ok_or_else(||io::Error::new(io::ErrorKind::NotFound,"ATELIER_IPC_IN"))?;
    let output = std::env::var_os("ATELIER_IPC_OUT").ok_or_else(||io::Error::new(io::ErrorKind::NotFound,"ATELIER_IPC_OUT"))?;
    let (r,_) = UnixStream::connect(input).await?.into_split();
    let (_,w) = UnixStream::connect(output).await?.into_split();
    Ok((r,w))
}
#[cfg(windows)]
async fn connect() -> io::Result<(impl AsyncRead+Unpin+Send+'static, impl AsyncWrite+Unpin+Send+'static)> {
    use tokio::net::windows::named_pipe::ClientOptions;
    let input = std::env::var_os("ATELIER_IPC_IN").ok_or_else(||io::Error::new(io::ErrorKind::NotFound,"ATELIER_IPC_IN"))?;
    let output = std::env::var_os("ATELIER_IPC_OUT").ok_or_else(||io::Error::new(io::ErrorKind::NotFound,"ATELIER_IPC_OUT"))?;
    let r = ClientOptions::new().read(true).write(false).open(input)?;
    let w = ClientOptions::new().read(false).write(true).open(output)?;
    Ok((r,w))
}

mod causal;
pub use causal::CausalContext;
mod facilities;
mod describe;
pub use describe::{describe, source_matches, VERSION};
pub use facilities::{StorageAssociationDeclaration, StorageAssociationWriteOptions};
#[cfg(test)] mod tests;
