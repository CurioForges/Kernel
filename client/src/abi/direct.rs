// Callback-facing API. All JSON pointers are borrowed through return, except
// for callback results whose ownership passes back to this library.
use super::*;
use tokio::runtime::Handle;

type Foreign = unsafe extern "C" fn(u64, *const c_char) -> *mut c_char;

#[derive(Clone)]
struct Scope {
    owner: u64,
    context: Option<CausalContext>,
    producer: Option<String>,
    cancellation: Option<watch::Receiver<Option<Value>>>,
}

struct CallbackScope {
    scope: Scope,
    completion: Option<oneshot::Sender<HandlerResult>>,
    captured: bool,
}

static SCOPES: LazyLock<Mutex<HashMap<u64, CallbackScope>>> = LazyLock::new(Default::default);

pub(super) fn release_captures(handle: u64) {
    SCOPES
        .lock()
        .unwrap()
        .retain(|_, entry| !entry.captured || entry.scope.owner != handle);
}

struct Lease(u64);
impl Drop for Lease {
    fn drop(&mut self) {
        SCOPES.lock().unwrap().remove(&self.0);
    }
}

fn returned(value: Value) -> HandlerResult {
    match value {
        Value::Object(mut envelope) if envelope.contains_key("ok") => {
            Ok(envelope.remove("ok").unwrap())
        }
        mut failure => Err(DomainExecutionFailed(failure["error"].take())),
    }
}

unsafe fn consume(pointer: *mut c_char) -> Result<Value> {
    if pointer.is_null() {
        return Ok(json!({"ok":null}));
    }
    let output = unsafe { CString::from_raw(pointer) };
    serde_json::from_slice(output.as_bytes()).map_err(invalid)
}

impl Scope {
    fn resolve(id: u64) -> Result<(Self, Arc<Bridge>, Handle)> {
        let scope = SCOPES
            .lock()
            .unwrap()
            .get(&id)
            .map(|entry| entry.scope.clone())
            .unwrap_or(Self {
                owner: id,
                context: None,
                producer: None,
                cancellation: None,
            });
        let client = lookup(scope.owner)?;
        Ok((
            scope,
            client.bridge.clone(),
            client.runtime.handle().clone(),
        ))
    }

    async fn enter<T>(&self, action: impl Future<Output = T>) -> T {
        match &self.context {
            Some(context) => context.run(action).await,
            None => action.await,
        }
    }

    // Never enter another language on the transport reader or a Tokio worker.
    async fn invoke(self, function: Foreign, data: Value) -> HandlerResult {
        self.launch(function, data).await?.await
    }

    // Enter listeners in delivery order. A deferred listener must not hold
    // later events behind its promise (e.g. changes during a snapshot).
    async fn launch(
        self,
        function: Foreign,
        data: Value,
    ) -> Result<impl Future<Output = HandlerResult>> {
        let (tx, rx) = oneshot::channel();
        let (lease, result) = tokio::task::spawn_blocking(move || {
            let input = CString::new(data.to_string()).unwrap();
            let lease = Lease(ticket());
            SCOPES.lock().unwrap().insert(
                lease.0,
                CallbackScope {
                    scope: self,
                    completion: Some(tx),
                    captured: false,
                },
            );
            let pointer = unsafe { function(lease.0, input.as_ptr()) };
            (lease, unsafe { consume(pointer) })
        })
        .await
        .map_err(invalid)?;
        let output = result?;
        Ok(async move {
            let answer = if output.get("deferred") == Some(&Value::Bool(true)) {
                rx.await.map_err(invalid)?
            } else {
                returned(output)
            };
            drop(lease);
            answer
        })
    }
}

// Promise-based hosts return this marker and complete the same scope once.
#[no_mangle]
pub extern "C" fn atelier_defer() -> *mut c_char {
    CString::new(r#"{"deferred":true}"#).unwrap().into_raw()
}

#[no_mangle]
pub unsafe extern "C" fn atelier_finish(scope: u64, output: *mut c_char) -> *mut c_char {
    boundary(|| {
        let value = unsafe { consume(output)? };
        let sender = SCOPES
            .lock()
            .unwrap()
            .get_mut(&scope)
            .and_then(|s| s.completion.take());
        Ok(json!(
            sender.is_some_and(|tx| tx.send(returned(value)).is_ok())
        ))
    })
}

#[no_mangle]
pub extern "C" fn atelier_capture(scope: u64) -> *mut c_char {
    boundary(|| {
        let (mut saved, _, _) = Scope::resolve(scope)?;
        saved.producer = None;
        saved.cancellation = None;
        let id = ticket();
        SCOPES.lock().unwrap().insert(
            id,
            CallbackScope {
                scope: saved,
                completion: None,
                captured: true,
            },
        );
        Ok(json!(id))
    })
}

#[no_mangle]
pub extern "C" fn atelier_release(capture: u64) -> *mut c_char {
    boundary(|| {
        let mut scopes = SCOPES.lock().unwrap();
        let active = scopes.get(&capture).is_some_and(|s| s.captured);
        if active {
            scopes.remove(&capture);
        }
        Ok(json!(active))
    })
}

#[no_mangle]
pub extern "C" fn atelier_stats(scope: u64) -> *mut c_char {
    boundary(|| Ok(json!(Scope::resolve(scope)?.1.domain.stats())))
}

#[no_mangle]
pub extern "C" fn atelier_new_staging_file(scope: u64) -> *mut c_char {
    perform(scope, |_, b| async move {
        Ok(json!(b.domain.new_staging_file().await?.0))
    })
}

#[no_mangle]
pub unsafe extern "C" fn atelier_put_object(
    scope: u64,
    path: *const c_char,
    staging: *const c_char,
) -> *mut c_char {
    perform(scope, |_, b| async move {
        b.domain
            .put_object(&text(path)?, text(staging)?.as_ref())
            .await
    })
}

#[no_mangle]
pub unsafe extern "C" fn atelier_file_reference(
    scope: u64,
    path: *const c_char,
    owner: *const c_char,
) -> *mut c_char {
    perform(scope, |_, b| async move {
        let owner = (!owner.is_null()).then(|| text(owner)).transpose()?;
        b.domain.get_object(&text(path)?,owner.as_deref()).await
    })
}

fn text(p: *const c_char) -> Result<String> {
    if p.is_null() {
        return Err(invalid("missing string"));
    }
    Ok(unsafe { CStr::from_ptr(p) }
        .to_str()
        .map_err(invalid)?
        .to_owned())
}

fn optional(p: *const c_char) -> Result<Value> {
    if p.is_null() {
        Ok(json!({}))
    } else {
        unsafe { read(p) }
    }
}

fn perform<F: Future<Output = Result<Value>>>(
    id: u64,
    f: impl FnOnce(Scope, Arc<Bridge>) -> F,
) -> *mut c_char {
    boundary(|| {
        let (scope, b, runtime) = Scope::resolve(id)?;
        runtime.block_on(scope.enter(async {
            tokio::select! {
                biased;
                _ = b.closing() => Err(closed()),
                value = f(scope.clone(),b.clone()) => value,
            }
        }))
    })
}

#[no_mangle]
pub unsafe extern "C" fn atelier_ok(json: *const c_char) -> *mut c_char {
    boundary(|| unsafe { read(json) })
}

#[no_mangle]
pub unsafe extern "C" fn atelier_fail(json: *const c_char) -> *mut c_char {
    catch_unwind(|| {
        let value = unsafe { read(json) }.unwrap_or_else(|e| e.data);
        CString::new(json!({"error":value}).to_string())
            .unwrap()
            .into_raw()
    })
    .unwrap_or(std::ptr::null_mut())
}

#[no_mangle]
pub unsafe extern "C" fn atelier_handler(
    handle: u64,
    contract: *const c_char,
    handler: Option<Foreign>,
) -> *mut c_char {
    boundary(|| {
        let cb = handler.ok_or_else(|| invalid("handler"))?;
        let definition = unsafe { read(contract)? };
        let name = string(&definition, "name")?.to_owned();
        let client = lookup(handle)?;
        let weak = Arc::downgrade(&client.bridge);
        client
            .bridge
            .domain
            .handler(&name, definition, move |message| {
                let bridge = weak.upgrade();
                async move {
                    let b = bridge.ok_or_else(closed)?;
                    let mut value = json!(message);
                    if message.cancellation.is_some() {
                        value["result_mode"] = json!("stream");
                    }
                    Scope {
                        owner: handle,
                        context: b.domain.capture_context(),
                        producer: Some(message.message_id),
                        cancellation: message.cancellation,
                    }
                    .invoke(cb, value)
                    .await
                }
            });
        Ok(Value::Null)
    })
}

#[no_mangle]
pub unsafe extern "C" fn atelier_on(
    handle: u64,
    event: *const c_char,
    listener: Option<Foreign>,
) -> *mut c_char {
    boundary(|| {
        let cb = listener.ok_or_else(|| invalid("listener"))?;
        let client = lookup(handle)?;
        let (tx, mut rx) = mpsc::unbounded_channel();
        client.bridge.domain.on(&text(event)?, move |data| {
            let _ = tx.send(data);
        });
        client.runtime.spawn(async move {
            while let Some(data) = rx.recv().await {
                let scope = Scope {
                    owner: handle,
                    context: None,
                    producer: None,
                    cancellation: None,
                };
                if let Ok(completion) = scope.launch(cb, data).await {
                    tokio::spawn(completion);
                }
            }
        });
        Ok(Value::Null)
    })
}

#[no_mangle]
pub unsafe extern "C" fn atelier_run(
    handle: u64,
    options: *const c_char,
    start: Option<Foreign>,
    close: Option<Foreign>,
) -> *mut c_char {
    perform(handle, |scope, b| async move {
        let declarations: Option<Vec<StorageAssociationDeclaration>> =
            serde_json::from_value(optional(options)?["storage_associations"].take())
                .map_err(invalid)?;
        let hook = |cb: Option<Foreign>| {
            let scope = scope.clone();
            async move {
                if let Some(f) = cb {
                    scope.invoke(f, Value::Null).await.map_err(failed)?;
                }
                Ok(())
            }
        };
        b.domain
            .run_startup(declarations.as_deref(), || hook(start), || hook(close))
            .await?;
        Ok(Value::Null)
    })
}

#[no_mangle]
pub extern "C" fn atelier_shutdown(scope: u64) -> *mut c_char {
    boundary(|| {
        Scope::resolve(scope)?.1.domain.shutdown();
        Ok(Value::Null)
    })
}

#[no_mangle]
pub extern "C" fn atelier_bindings(scope: u64) -> *mut c_char {
    boundary(|| Ok(Scope::resolve(scope)?.1.domain.bindings()))
}

#[no_mangle]
pub extern "C" fn atelier_wait_cancelled(scope: u64) -> *mut c_char {
    perform(scope, |s, _| async move {
        Ok(stream_cancellation(s.cancellation)
            .await
            .unwrap_or_default())
    })
}

#[no_mangle]
pub unsafe extern "C" fn atelier_emit(scope: u64, value: *const c_char) -> *mut c_char {
    perform(scope, |s, b| async move {
        b.domain
            .emit_stream(
                s.producer
                    .as_deref()
                    .ok_or_else(|| invalid("producer scope"))?,
                unsafe { read(value)? },
            )
            .await
            .map_err(failed)?;
        Ok(Value::Null)
    })
}

#[no_mangle]
pub unsafe extern "C" fn atelier_period(
    scope: u64,
    name: *const c_char,
    work: Option<Foreign>,
) -> *mut c_char {
    perform(scope, |s, b| async move {
        period(s, b, text(name)?, work.ok_or_else(|| invalid("work"))?).await
    })
}

async fn period(mut s: Scope, b: Arc<Bridge>, name: String, cb: Foreign) -> Result<Value> {
    b.domain
        .period(&name, async {
            s.context = b.domain.capture_context();
            s.invoke(cb, Value::Null).await
        })
        .await
        .map_err(failed)
}

#[no_mangle]
pub unsafe extern "C" fn atelier_begin_period(
    scope: u64,
    name: *const c_char,
    work: Option<Foreign>,
    done: Option<Foreign>,
) -> *mut c_char {
    boundary(|| {
        let name = text(name)?;
        let work = work.ok_or_else(|| invalid("work"))?;
        begin(scope, done, move |s, b| period(s, b, name, work))
    })
}

#[no_mangle]
pub unsafe extern "C" fn atelier_log(
    scope: u64,
    level: *const c_char,
    message: *const c_char,
    fields: *const c_char,
) -> *mut c_char {
    perform(scope, |_, b| async move {
        b.domain
            .log(&text(level)?, &text(message)?, optional(fields)?)
            .await?;
        Ok(Value::Null)
    })
}

#[derive(Deserialize)]
struct Body {
    #[serde(default = "empty")]
    params: Value,
    #[serde(default = "empty")]
    data: Value,
    timeout_ms: Option<u64>,
    session: Option<Value>,
    #[serde(default)]
    delivery: crate::MessageDelivery,
}
fn empty() -> Value {
    json!({})
}

struct Request {
    target: String,
    kind: String,
    body: Body,
    chunk: Option<Foreign>,
}
impl Request {
    fn new(
        target: *const c_char,
        kind: *const c_char,
        body: *const c_char,
        chunk: Option<Foreign>,
    ) -> Result<Self> {
        Ok(Self {
            target: text(target)?,
            kind: text(kind)?,
            body: serde_json::from_value(optional(body)?).map_err(invalid)?,
            chunk,
        })
    }
    async fn submit(self, s: Scope, b: Arc<Bridge>) -> Result<Value> {
        let mut options = RequestOptions::from(self.body.timeout_ms.map(Duration::from_millis));
        options.session = self.body.session;
        options.delivery = self.body.delivery;
        if let Some(cb) = self.chunk {
            options = options.try_on_chunk(move |data| {
                let context = s.clone();
                async move { context.invoke(cb, data).await.map(|_| ()).map_err(failed) }
            });
        }
        Ok(json!(
            b.domain
                .request(
                    &self.target,
                    &self.kind,
                    self.body.params,
                    self.body.data,
                    options
                )
                .await?
        ))
    }
}

#[no_mangle]
pub unsafe extern "C" fn atelier_request(
    scope: u64,
    target: *const c_char,
    message_type: *const c_char,
    body: *const c_char,
    chunk: Option<Foreign>,
) -> *mut c_char {
    perform(scope, |s, b| async move {
        Request::new(target, message_type, body, chunk)?
            .submit(s, b)
            .await
    })
}

#[no_mangle]
pub unsafe extern "C" fn atelier_begin(
    scope: u64,
    target: *const c_char,
    message_type: *const c_char,
    body: *const c_char,
    chunk: Option<Foreign>,
    done: Option<Foreign>,
) -> *mut c_char {
    boundary(|| {
        let request = Request::new(target, message_type, body, chunk)?;
        begin(scope, done, move |s, b| request.submit(s, b))
    })
}

fn begin<F: Future<Output = Result<Value>> + Send + 'static>(
    scope: u64,
    done: Option<Foreign>,
    action: impl FnOnce(Scope, Arc<Bridge>) -> F,
) -> Result<Value> {
    let (s, b, runtime) = Scope::resolve(scope)?;
    let cb = done.ok_or_else(|| invalid("done"))?;
    let future = action(s.clone(), b.clone());
    let (id, rx) = b.operation();
    runtime.spawn(async move {
        let data = b.complete(id, rx, s.enter(future)).await;
        let _ = s.invoke(cb, data).await;
    });
    Ok(json!(id))
}

#[no_mangle]
pub extern "C" fn atelier_cancel(scope: u64, operation: u64) -> *mut c_char {
    boundary(|| {
        let (_, b, _) = Scope::resolve(scope)?;
        Ok(json!(b.cancel(operation)))
    })
}

fn facility(
    scope: u64,
    target: &str,
    operation: *const c_char,
    input: *const c_char,
) -> *mut c_char {
    perform(scope, |_, b| async move {
        let body: Body = serde_json::from_value(optional(input)?).map_err(invalid)?;
        Ok(b.domain
            .request(
                target,
                &text(operation)?,
                body.params,
                body.data,
                body.timeout_ms.map(Duration::from_millis),
            )
            .await?
            .data)
    })
}

#[no_mangle]
pub unsafe extern "C" fn atelier_registry(
    scope: u64,
    operation: *const c_char,
    input: *const c_char,
) -> *mut c_char {
    facility(scope, "kernel.registry", operation, input)
}

#[no_mangle]
pub unsafe extern "C" fn atelier_storage(
    scope: u64,
    operation: *const c_char,
    input: *const c_char,
) -> *mut c_char {
    facility(scope, "kernel.storage", operation, input)
}

#[no_mangle]
pub unsafe extern "C" fn atelier_logger(
    scope: u64,
    operation: *const c_char,
    input: *const c_char,
) -> *mut c_char {
    facility(scope, "kernel.logger", operation, input)
}

#[no_mangle]
pub unsafe extern "C" fn atelier_telemetry(
    scope: u64,
    operation: *const c_char,
    input: *const c_char,
) -> *mut c_char {
    facility(scope, "kernel.telemetry", operation, input)
}

#[no_mangle]
pub unsafe extern "C" fn atelier_notify(
    scope: u64,
    operation: *const c_char,
    input: *const c_char,
) -> *mut c_char {
    facility(scope, "kernel.notify", operation, input)
}

#[no_mangle]
pub unsafe extern "C" fn atelier_runtime(
    scope: u64,
    operation: *const c_char,
    input: *const c_char,
) -> *mut c_char {
    facility(scope, "kernel.runtime", operation, input)
}

#[no_mangle]
pub unsafe extern "C" fn atelier_observer(
    scope: u64,
    operation: *const c_char,
    input: *const c_char,
) -> *mut c_char {
    facility(scope, "kernel.observer", operation, input)
}

#[no_mangle]
pub unsafe extern "C" fn atelier_events(
    scope: u64,
    operation: *const c_char,
    input: *const c_char,
) -> *mut c_char {
    facility(scope, "kernel.events", operation, input)
}

#[no_mangle]
pub unsafe extern "C" fn atelier_supervisor(
    scope: u64,
    operation: *const c_char,
    input: *const c_char,
) -> *mut c_char {
    facility(scope, "kernel.supervisor", operation, input)
}

#[no_mangle]
pub extern "C" fn atelier_describe(scope: u64) -> *mut c_char {
    perform(scope, |_, b| async move {
        let mut catalog = b
            .domain
            .query_handlers(json!({"scope":"builtin","view":"full"}))
            .await?;
        for row in catalog["handlers"].as_array_mut().unwrap() {
            row["method"] = json!(format!("atelier_{}", string(row, "handler")?));
        }
        Ok(json!({
            "abi":{"major":atelier_version()>>16,"minor":atelier_version()&65535},
            "declarations":include_str!(concat!(env!("OUT_DIR"),"/atelier.h")),
            "ownership":{"input":"borrowed NUL-terminated UTF-8 through return","output":"copy then atelier_free once, or transfer to Rust as callback return","callbacks":"retain until atelier_close returns and all calls finish"},
            "lifecycle":["atelier_open","atelier_handler","atelier_on","atelier_run","atelier_shutdown","atelier_close"],
            "facilities":catalog["handlers"].take(),
            "facility_arguments":{
                "scope":"uint64 client handle or callback scope",
                "operation":"required UTF-8 contract.messages[].message_type or caller-defined type where advertised",
                "input":{"type":"object","default":{},"properties":{
                    "params":{"schema":"selected message.params_schema","default":{}},
                    "data":{"schema":"selected message.data_schema","default":{}},
                    "timeout_ms":{"type":["integer","null"],"minimum":0,"default":null,"description":"optional separate submission and terminal wait limits in milliseconds"}
                }},
                "protocols":{"domain_message":"call method, ok contains result_schema data","kernel_to_domain_event":"register atelier_on before subscription; callback receives event data only, no receipt","domain_to_kernel_frame":"client managed; atelier_log confirms transport write only, not journal persistence; no delivery receipt"}
            },
            "events":{"log":"logger","notify":"notify","telemetry":"telemetry","observation":"observer","domain_event":"events","receipt":"automatically correlated; optional atelier_on receives the original receipt frame","ready_result":"optional atelier_on receives the Ready result frame for storage associations"},
            "response":{"ok":"completed data for facilities, full receipt for requests","error":{"status":"string","message_id":"string or null","data":"original failure details"},"statuses":{"contract_invalid":"input or contract rejected at admission or during native handler processing (may follow Started)","response_contract_invalid":"producer result rejected after execution","execution_failed":"original failure data","target_invalid":"unavailable target","invalid_request":"malformed ABI input","client_closed":"expired scope or released handle","local_backpressure":"local operation rejected before submission (client closed, not connected, or already run)","local_timeout":"local wait ended","transport_closed":"endpoint closed","invocation_abandoned":"local cancellation; remote outcome may be unknown","runtime_error":"local client runtime could not be initialized","file_io":"local TMP filesystem operation failed","unknown_message":"local message-result slot is not tracked","local_wait_failed":"local per-target result wait failed"},"local_failure":"outcome may be unknown after submission; inspect data.submitted when present; no automatic retry"},
            "context":{"atelier_capture":"retain causal association only, without extending handler authority","atelier_release":"release a captured scope","atelier_period":"run work under a named period","atelier_begin_period":"asynchronous period, cancel by operation ID"},
            "local":{"atelier_stats":"local client counters","atelier_bindings":"assigned ports after connection","atelier_new_staging_file":"allocate a closed TMP relative to the domain working directory","atelier_put_object":"publish closed relative TMP, returning metadata with access_path","atelier_file_reference":"get C4 object with relative access_path, owner defaults to this domain"},
            "callback":{"async":"return atelier_defer and complete via atelier_finish(scope, owned result or NULL) once; scope valid until finish or cancellation","scope":"borrowed client with automatic causal context, valid until return","input":"borrowed JSON","return":"NULL for success null, atelier_ok or atelier_fail transfers ownership","chunk":"return success after consumption to grant one credit","producer":"atelier_emit waits for credit, atelier_wait_cancelled returns stream cancellation details or null if unavailable"},
            "run_options":{"storage_associations":{"type":"array","optional":true,"items":{"type":"object","required":["group_id","record_id","path"],"properties":{"group_id":{"type":"string","description":"Shared binding group ID"},"record_id":{"type":"string","description":"Record in this domain"},"path":{"type":"string","description":"JSON Pointer to this domain's bound field"}}},"description":"Complete calling-generation declaration sent with Ready; receive ready_result via atelier_on."}},
            "handler":{"registration":"Definitions collected locally by atelier_handler and submitted as a batch at startup. See kernel.registry RegisterHandlers for compiler limits and schema extensions.","required":["name","purpose","version","messages"],"messages":{
                "required":["params_schema","data_schema","result_schema","example"],
                "oneOf":[{"required":["message_type"]},{"required":["message_type_mode"],"properties":{"message_type_mode":{"const":"caller_defined"}}}],
                "example":{"required":["params","data","result"],"description":"params must be an object; each example must validate against its schema"},
                "schema_extension":{"x-atelier-c4":{"value":true,"description":"Declare a C4 file-object slot. Requires owner, virtual_path and matching relative access_path; no physical_path. At execution, the referenced published object must exist; registration examples require only a valid logical reference. Unmarked business fields are not inspected for C4 paths."}},
                "interaction_mode":{"enum":["ordinary","session"],"default":"ordinary"},
                "result_mode":{"enum":["single","stream"],"default":"single","stream_requires":["chunk_schema","example.chunk"]}
            }},
            "request":{"required":["scope","target","message_type"],"body":"facility input plus optional session and delivery",
                "session":{"ordinary":"omit session","open":{"operation":"open"},"call":{"operation":"call","session_id":"string"},"close":{"operation":"close","session_id":"string"},"requires":"both participants subscribe to domain events; close with SessionClose"},
                "delivery":crate::MessageDelivery::describe(),
                "delivery_semantics":{"durable":"For business targets, an assembled but offline domain causes the payload to wait in the source generation's attached container; only Ledger metadata is recorded before target admission. No Sent until the target accepts. Source retirement or shutdown settles not_started; no restart replay. An unassembled target is rejected.","volatile":"An unavailable target is rejected without waiting.","builtin":"Kernel selects the fixed infrastructure delivery policy independently of the requested business delivery intent."},
                "result_mode":{"single":"NULL chunk","stream":"provide chunk callback"},"async":"atelier_begin takes done callback, returns id for atelier_cancel"},
            "fanout":{"body":"facility input plus optional delivery","mode":"ordinary single-result only; use request/begin for streaming or sessions","targets":"nonempty JSON string array; deduplicated in first-occurrence order","result":"ordered per-target outcome envelopes, one per unique target; submission failure returns an error envelope",
                "delivery":crate::MessageDelivery::describe()}
        }))
    })
}

#[no_mangle]
pub unsafe extern "C" fn atelier_fanout(
    scope: u64,
    targets: *const c_char,
    message_type: *const c_char,
    input: *const c_char,
) -> *mut c_char {
    perform(scope, |_, b| async move {
        let list = unsafe { read(targets)? };
        let names: Vec<&str> = serde::Deserialize::deserialize(&list).map_err(invalid)?;
        let body: Body = serde_json::from_value(optional(input)?).map_err(invalid)?;
        let timeout = body.timeout_ms.map(Duration::from_millis);
        let ids = b
            .domain
            .send_many_with_delivery(
                &names,
                &text(message_type)?,
                body.params,
                body.data,
                timeout,
                body.delivery,
            )
            .await?;
        Ok(Value::Array(
            b.domain
                .wait_results(&ids, timeout)
                .await
                .into_iter()
                .zip(ids)
                .map(|(mut outcome, id)| {
                    if let Err(error) = &mut outcome {
                        if error.status == "local_timeout" {
                            let _ = b.domain.forget_result(&id);
                        }
                        error.message_id.get_or_insert(id);
                    }
                    result(outcome)
                })
                .collect(),
        ))
    })
}
