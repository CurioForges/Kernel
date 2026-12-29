//! Process-local C boundary. Foreign code runs only on the caller's event loop.
//! No raw Rust handle, future, file descriptor or callback crosses this boundary.
use super::*;
use std::{
    ffi::{c_char, CStr, CString},
    panic::{catch_unwind, AssertUnwindSafe},
    sync::{
        atomic::{AtomicU64, Ordering},
        LazyLock,
    },
};
use tokio::runtime::{Builder, Runtime};

static CLIENTS: LazyLock<Mutex<HashMap<u64, Arc<Client>>>> = LazyLock::new(Default::default);
static NEXT: AtomicU64 = AtomicU64::new(1);
fn ticket() -> u64 {
    NEXT.fetch_add(1, Ordering::Relaxed)
}

// Only foreign callers own the runtime. Spawned tasks may hold the bridge,
// never the client. Dropping the last handle joins workers outside the registry.
struct Client {
    runtime: Runtime,
    bridge: Arc<Bridge>,
    events: tokio::sync::Mutex<mpsc::UnboundedReceiver<Value>>,
}
struct Bridge {
    domain: AtelierDomain,
    events: mpsc::UnboundedSender<Value>,
    replies: Mutex<HashMap<u64, Pending>>,
    captures: Mutex<HashMap<u64, CausalContext>>,
    operations: Mutex<HashMap<u64, oneshot::Sender<()>>>,
    closed: watch::Sender<bool>,
}
struct Pending {
    answer: oneshot::Sender<HandlerResult>,
    context: Option<CausalContext>,
    cancellation: Option<watch::Receiver<Option<Value>>>,
}
struct ReplyGuard<'a>(&'a Bridge, u64);
impl Drop for ReplyGuard<'_> {
    fn drop(&mut self) {
        self.0.replies.lock().unwrap().remove(&self.1);
    }
}
fn invalid(reason: impl ToString) -> DomainRequestError {
    DomainRequestError::local("invalid_request", json!({"reason":reason.to_string()}))
}
fn closed() -> DomainRequestError {
    DomainRequestError::local("client_closed", Value::Null)
}
fn result<T: Serialize>(r: Result<T>) -> Value {
    match r {
        Ok(value) => json!({"ok":value}),
        Err(e) => json!({"error":{"status":e.status,"data":e.data,"message_id":e.message_id}}),
    }
}
fn boundary(f: impl FnOnce() -> Result<Value>) -> *mut c_char {
    catch_unwind(AssertUnwindSafe(|| {
        CString::new(result(f()).to_string()).unwrap().into_raw()
    }))
    .unwrap_or(std::ptr::null_mut())
}
unsafe fn read(input: *const c_char) -> Result<Value> {
    if input.is_null() {
        return Err(invalid("null input"));
    }
    serde_json::from_slice(unsafe { CStr::from_ptr(input) }.to_bytes()).map_err(invalid)
}
fn lookup(handle: u64) -> Result<Arc<Client>> {
    CLIENTS
        .lock()
        .unwrap()
        .get(&handle)
        .cloned()
        .ok_or_else(closed)
}
fn string<'a>(v: &'a Value, key: &str) -> Result<&'a str> {
    v[key]
        .as_str()
        .ok_or_else(|| invalid(format!("expected string: {key}")))
}
fn field(v: &Value, key: &str) -> Value {
    v.get(key).cloned().unwrap_or_else(|| json!({}))
}

#[no_mangle]
pub extern "C" fn atelier_version() -> u32 {
    0x0001_0000
}

#[no_mangle]
pub unsafe extern "C" fn atelier_free(output: *mut c_char) {
    if !output.is_null() {
        drop(unsafe { CString::from_raw(output) });
    }
}

#[no_mangle]
pub unsafe extern "C" fn atelier_open(input: *const c_char) -> *mut c_char {
    boundary(|| {
        let options = unsafe { read(input)? };
        if options["abi"] != 1 {
            return Err(invalid("unsupported ABI major"));
        }
        let domain = AtelierDomain::new(string(&options, "domain")?);
        let (events, receiver) = mpsc::unbounded_channel();
        let bridge = Arc::new(Bridge {
            domain,
            events,
            replies: Mutex::default(),
            captures: Mutex::default(),
            operations: Mutex::default(),
            closed: watch::channel(false).0,
        });
        if let Some(kinds) = options.get("events") {
            for kind in serde_json::from_value::<Vec<String>>(kinds.clone()).map_err(invalid)? {
                let events = bridge.events.clone();
                let event = kind.clone();
                bridge.domain.on(&kind, move |data| {
                    let _ = events.send(json!({"event":event,"data":data}));
                });
            }
        }
        if let Some(handlers) = options.get("handlers") {
            for definition in handlers
                .as_array()
                .ok_or_else(|| invalid("expected handlers array"))?
            {
                let name = string(definition, "name")?;
                let weak = Arc::downgrade(&bridge);
                bridge
                    .domain
                    .handler(name, definition.clone(), move |message| {
                        let bridge = weak.upgrade();
                        async move {
                            let b = bridge.ok_or_else(closed)?;
                            let mut payload = json!(message);
                            if message.cancellation.is_some() {
                                payload["result_mode"] = json!("stream");
                            }
                            b.callback("handler", payload, 0, message.cancellation)
                                .await
                        }
                    });
            }
        }
        let runtime = Builder::new_multi_thread()
            .worker_threads(2)
            .enable_all()
            .build()
            .map_err(|e| DomainRequestError::local("runtime_error", json!(e.to_string())))?;
        let id = ticket();
        CLIENTS.lock().unwrap().insert(
            id,
            Arc::new(Client {
                runtime,
                bridge,
                events: tokio::sync::Mutex::new(receiver),
            }),
        );
        Ok(json!(id))
    })
}

#[no_mangle]
pub unsafe extern "C" fn atelier_call(handle: u64, input: *const c_char) -> *mut c_char {
    boundary(|| {
        let c = lookup(handle)?;
        let mut command = unsafe { read(input)? };
        let b = &c.bridge;
        match string(&command, "op")? {
            "reply" => {
                let id = command["id"].as_u64().ok_or_else(|| invalid("reply id"))?;
                let reply = b
                    .replies
                    .lock()
                    .unwrap()
                    .remove(&id)
                    .ok_or_else(|| invalid("inactive callback"))?;
                let answer = match command.get_mut("failure") {
                    Some(error) => Err(DomainExecutionFailed(error.take())),
                    None => Ok(command["data"].take()),
                };
                reply
                    .answer
                    .send(answer)
                    .map_err(|_| invalid("callback ended"))?;
                Ok(Value::Null)
            }
            "cancel" => {
                let id = command["id"]
                    .as_u64()
                    .ok_or_else(|| invalid("operation id"))?;
                Ok(json!(b
                    .operations
                    .lock()
                    .unwrap()
                    .remove(&id)
                    .is_some_and(|s| s.send(()).is_ok())))
            }
            _ if command["async"] == true => {
                let id = ticket();
                let (tx, rx) = oneshot::channel();
                b.operations.lock().unwrap().insert(id, tx);
                let bridge = b.clone();
                c.runtime.spawn(async move {
                    let answer = tokio::select! {
                        biased;
                        _ = rx => Err(DomainRequestError::local("invocation_abandoned",json!({"outcome":"unknown"}))),
                        r = bridge.execute(command,id) => r,
                    };
                    bridge.operations.lock().unwrap().remove(&id);
                    let _ = bridge.events.send(json!({"event":"result","id":id,"data":result(answer)}));
                });
                Ok(json!(id))
            }
            _ => c.runtime.block_on(b.execute(command, 0)),
        }
    })
}

#[no_mangle]
pub extern "C" fn atelier_next(handle: u64) -> *mut c_char {
    boundary(|| {
        let c = lookup(handle)?;
        c.runtime.block_on(async {
            tokio::select! {
                biased;
                _ = c.bridge.closing() => Err(closed()),
                data = async { c.events.lock().await.recv().await } => data.ok_or_else(closed),
            }
        })
    })
}

#[no_mangle]
pub extern "C" fn atelier_close(handle: u64) -> *mut c_char {
    boundary(|| {
        let client = CLIENTS.lock().unwrap().remove(&handle).ok_or_else(closed)?;
        client.bridge.closed.send_replace(true);
        client.bridge.domain.shutdown();
        Ok(Value::Null)
    })
}

impl Bridge {
    async fn closing(&self) {
        let _ = self.closed.subscribe().wait_for(|done| *done).await;
    }

    async fn callback(
        &self,
        event: &str,
        data: Value,
        operation: u64,
        cancellation: Option<watch::Receiver<Option<Value>>>,
    ) -> HandlerResult {
        let id = ticket();
        let (answer, rx) = oneshot::channel();
        self.replies.lock().unwrap().insert(
            id,
            Pending {
                answer,
                context: self.domain.capture_context(),
                cancellation,
            },
        );
        let _guard = ReplyGuard(self, id);
        self.events
            .send(json!({"event":event,"id":id,"operation":operation,"data":data}))
            .map_err(|_| closed())?;
        rx.await.map_err(|_| closed())?
    }

    async fn execute(&self, command: Value, id: u64) -> Result<Value> {
        let scope = if let Some(token) = command.get("context") {
            let key = token.as_u64().ok_or_else(|| invalid("context"))?;
            if let Some(reply) = self.replies.lock().unwrap().get(&key) {
                reply.context.clone()
            } else {
                Some(
                    self.captures
                        .lock()
                        .unwrap()
                        .get(&key)
                        .cloned()
                        .ok_or_else(|| invalid("inactive context"))?,
                )
            }
        } else {
            None
        };
        let action = self.dispatch(command, id);
        tokio::select! {
            biased;
            _ = self.closing() => Err(closed()),
            answer = async { match scope {Some(scope) => scope.run(action).await, None => action.await} } => answer,
        }
    }

    async fn hook(&self, enabled: bool, event: &str, id: u64) -> Result<()> {
        if enabled {
            self.callback(event, Value::Null, id, None)
                .await
                .map_err(failed)?;
        }
        Ok(())
    }

    async fn dispatch(&self, mut v: Value, id: u64) -> Result<Value> {
        let d = &self.domain;
        let timeout = match v.get("timeout_ms") {
            None | Some(Value::Null) => None,
            Some(ms) => Some(Duration::from_millis(
                ms.as_u64().ok_or_else(|| invalid("timeout_ms"))?,
            )),
        };
        let data = v
            .get_mut("data")
            .map(Value::take)
            .unwrap_or_else(|| json!({}));
        let params = || field(&v, "params");
        let arg = |key| string(&v, key);
        let owner = v["owner"].as_str();
        let op = arg("op")?;
        match op {
            "run" => {
                let associations: Option<Vec<StorageAssociationDeclaration>> =
                    serde_json::from_value(v["storage_associations"].clone()).map_err(invalid)?;
                d.run_startup(
                    associations.as_deref(),
                    || self.hook(v["start"] == true, "start", id),
                    || self.hook(v["close"] == true, "close", id),
                )
                .await?;
                Ok(Value::Null)
            }
            "shutdown" => {
                d.shutdown();
                Ok(Value::Null)
            }
            "capture_context" => {
                let Some(scope) = d.capture_context() else {
                    return Ok(Value::Null);
                };
                let token = ticket();
                self.captures.lock().unwrap().insert(token, scope);
                Ok(json!(token))
            }
            "release_context" => Ok(json!(self
                .captures
                .lock()
                .unwrap()
                .remove(&v["id"].as_u64().ok_or_else(|| invalid("id"))?)
                .is_some())),
            "stats" => Ok(json!(d.stats())),
            "bindings" => Ok(d.bindings()),
            "send" => {
                let targets: Vec<&str> =
                    serde::Deserialize::deserialize(&v["targets"]).map_err(invalid)?;
                Ok(json!(
                    d.send_many(&targets, arg("message_type")?, params(), data, timeout)
                        .await?
                ))
            }
            "request" | "open_session" => {
                let mut options = RequestOptions::from(timeout);
                if op == "open_session" {
                    options = options.opening_session();
                } else if let Some(session) = v.get("session_id") {
                    options =
                        options.in_session(session.as_str().ok_or_else(|| invalid("session_id"))?);
                }
                let (fail, mut failed_chunk) = mpsc::channel(1);
                if v["stream"] == true {
                    options = options.on_chunk(move |chunk| {
                        let fail = fail.clone();
                        async move {
                            if let Err(e) = self.callback("chunk", chunk, id, None).await {
                                let _ = fail.send(failed(e)).await;
                                std::future::pending::<()>().await;
                            }
                        }
                    });
                }
                tokio::select! {
                    Some(error) = failed_chunk.recv() => Err(error),
                    receipt = d.request(arg("target")?,arg("message_type")?,params(),data,options) => Ok(json!(receipt?)),
                }
            }
            "close_session" => Ok(json!(
                d.close_session(arg("target")?, arg("session_id")?).await?
            )),
            "emit_stream" => {
                d.emit_stream(arg("message_id")?, data)
                    .await
                    .map_err(failed)?;
                Ok(Value::Null)
            }
            "wait_cancelled" => {
                let mut rx = v["id"]
                    .as_u64()
                    .and_then(|id| self.replies.lock().unwrap().get(&id)?.cancellation.clone());
                Ok(match &mut rx {
                    Some(rx) => rx
                        .wait_for(Option::is_some)
                        .await
                        .ok()
                        .and_then(|r| r.clone())
                        .unwrap_or_default(),
                    None => Value::Null,
                })
            }
            "wait_result" => Ok(json!(d.wait_result(arg("message_id")?, timeout).await?)),
            "wait_results" => {
                let ids: Vec<String> =
                    serde_json::from_value(v["message_ids"].clone()).map_err(invalid)?;
                Ok(Value::Array(
                    d.wait_results(&ids, timeout)
                        .await
                        .into_iter()
                        .map(result)
                        .collect(),
                ))
            }
            "forget_result" => Ok(json!(d.forget_result(arg("message_id")?)?)),
            "report_receipt" => {
                d.report_receipt(arg("message_id")?, arg("target")?, arg("status")?, data)
                    .await?;
                Ok(Value::Null)
            }
            "period" => d
                .period(arg("name")?, self.callback("period", data, id, None))
                .await
                .map_err(failed),
            "log" => {
                d.log(arg("level")?, arg("message")?, field(&v, "fields"))
                    .await?;
                Ok(Value::Null)
            }
            "notify" => {
                d.notify(
                    arg("level")?,
                    arg("message")?,
                    v["title"].as_str().unwrap_or_default(),
                    field(&v, "details"),
                )
                .await
            }
            "storage_insert" | "storage_update" => {
                let insert = op == "storage_insert";
                let revision = v.get_mut("expected_revision").map(Value::take);
                d.storage_write(insert, v, data, revision).await
            }
            "storage_association_query" => {
                d.storage_association_query(v["group_id"].as_str()).await
            }
            "storage_query" => d.storage_query(params()).await,
            "storage_delete" => d.storage_delete(params()).await,
            "query_handlers" => d.query_handlers(params()).await,
            "query_logs" => d.query_logs(params()).await,
            "query_progress" => d.query_progress().await,
            "query_observer" => d.query_observer(params()).await,
            "query_runtime" => d.query_runtime(params()).await,
            "supervisor_start" => d.supervisor_start(params()).await,
            "supervisor_stop" => d.supervisor_stop(arg("domain")?).await,
            "supervisor_restart" => d.supervisor_restart(arg("domain")?).await,
            "supervisor_update" => d.supervisor_update(params()).await,
            "subscribe_logs" => d.subscribe_logs().await,
            "unsubscribe_logs" => d.unsubscribe_logs().await,
            "subscribe_notify" => d.subscribe_notify().await,
            "unsubscribe_notify" => d.unsubscribe_notify().await,
            "subscribe_telemetry" => d.subscribe_telemetry().await,
            "unsubscribe_telemetry" => d.unsubscribe_telemetry().await,
            "subscribe_observer" => d.subscribe_observer().await,
            "unsubscribe_observer" => d.unsubscribe_observer().await,
            "subscribe_domain_events" => d.subscribe_domain_events().await,
            "unsubscribe_domain_events" => d.unsubscribe_domain_events().await,
            "new_staging_file" => Ok(json!(d.new_staging_file().await?.0)),
            "put_object" => d.put_object(arg("path")?, arg("staging")?.as_ref()).await,
            "get_object" => d.get_object(arg("path")?, owner).await,
            "list_objects" => d.list_objects(owner).await,
            "delete_object" => d.delete_object(arg("path")?, owner).await,
            "file_reference" => Ok(d.file_reference(arg("path")?, owner)),
            _ => Err(invalid(format!("unknown operation: {op}"))),
        }
    }
}
fn failed(e: DomainExecutionFailed) -> DomainRequestError {
    DomainRequestError::local("execution_failed", e.0)
}

#[cfg(test)]
#[test]
fn distributed_header_matches_exports() {
    assert_eq!(
        include_str!(concat!(env!("OUT_DIR"), "/atelier.h")),
        include_str!("../include/atelier.h").replace("\r\n", "\n")
    );
}
