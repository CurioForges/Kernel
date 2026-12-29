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

static SCOPES: LazyLock<Mutex<HashMap<u64, Scope>>> = LazyLock::new(Default::default);

struct Lease(u64);
impl Drop for Lease {
    fn drop(&mut self) {
        SCOPES.lock().unwrap().remove(&self.0);
    }
}

impl Scope {
    fn resolve(id: u64) -> Result<(Self, Arc<Bridge>, Handle)> {
        let scope = SCOPES.lock().unwrap().get(&id).cloned().unwrap_or(Self {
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
        tokio::task::spawn_blocking(move || {
            let input = CString::new(data.to_string()).unwrap();
            let lease = Lease(ticket());
            SCOPES.lock().unwrap().insert(lease.0, self);
            let pointer = unsafe { function(lease.0, input.as_ptr()) };
            if pointer.is_null() {
                return Ok(Value::Null);
            }
            let output = unsafe { CString::from_raw(pointer) };
            let mut reply: Value = serde_json::from_slice(output.as_bytes()).map_err(invalid)?;
            if let Some(value) = reply.get_mut("ok") {
                return Ok(value.take());
            }
            Err(DomainExecutionFailed(reply["error"].take()))
        })
        .await
        .map_err(invalid)?
    }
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
                let _ = Scope {
                    owner: handle,
                    context: None,
                    producer: None,
                    cancellation: None,
                }
                .invoke(cb, data)
                .await;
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
    perform(scope, |mut s, b| async move {
        let cb = work.ok_or_else(|| invalid("work"))?;
        b.domain
            .period(&text(name)?, async {
                s.context = b.domain.capture_context();
                s.invoke(cb, Value::Null).await
            })
            .await
            .map_err(failed)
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
        let (s, b, runtime) = Scope::resolve(scope)?;
        let cb = done.ok_or_else(|| invalid("done"))?;
        let request = Request::new(target, message_type, body, chunk)?;
        let (id, rx) = b.operation();
        runtime.spawn(async move {
            let data = b
                .complete(id, rx, s.enter(request.submit(s.clone(), b.clone())))
                .await;
            let _ = s.invoke(cb, data).await;
        });
        Ok(json!(id))
    })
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
                "protocols":{"domain_message":"call method, ok contains result_schema data","kernel_to_domain_event":"register atelier_on before subscription, no receipt","domain_to_kernel_frame":"client managed, use atelier_log for log records"}
            },
            "events":{"log":"logger","notify":"notify","telemetry":"telemetry","observation":"observer","domain_event":"events","receipt":"automatic","ready_result":"automatic"},
            "response":{"ok":"completed data for facilities, full receipt for requests","error":{"status":"string","message_id":"string or null","data":"original failure details"},"statuses":{"contract_invalid":"admission rejected","response_contract_invalid":"producer result rejected after execution","execution_failed":"original failure data","target_invalid":"unavailable target","invalid_request":"malformed ABI input","client_closed":"expired scope or released handle","local_backpressure":"local capacity exhausted","local_timeout":"local wait ended","transport_closed":"endpoint closed","invocation_abandoned":"local cancellation"},"local_failure":"outcome may be unknown; no automatic retry"},
            "callback":{"scope":"borrowed client with automatic causal context, valid until return","input":"borrowed JSON","return":"NULL for success null, atelier_ok or atelier_fail transfers ownership","chunk":"return success after consumption to grant one credit","producer":"atelier_emit waits for credit, atelier_wait_cancelled returns stream cancellation details or null if unavailable"},
            "handler":{"required":["name","purpose","version","messages"],"messages":{
                "required":["params_schema","data_schema","result_schema","example"],
                "oneOf":[{"required":["message_type"]},{"required":["message_type_mode"],"properties":{"message_type_mode":{"const":"caller_defined"}}}],
                "example":{"required":["params","data","result"]},
                "interaction_mode":{"enum":["ordinary","session"],"default":"ordinary"},
                "result_mode":{"enum":["single","stream"],"default":"single","stream_requires":["chunk_schema","example.chunk"]}
            }},
            "request":{"required":["scope","target","message_type"],"body":"facility input plus optional session",
                "session":{"ordinary":"omit session","open":{"operation":"open"},"call":{"operation":"call","session_id":"string"},"close":{"operation":"close","session_id":"string"},"requires":"both participants subscribe to domain events; close with SessionClose"},
                "delivery":{"single":"NULL chunk","stream":"provide chunk callback"},"async":"atelier_begin takes done callback, returns id for atelier_cancel"}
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
            .send_many(
                &names,
                &text(message_type)?,
                body.params,
                body.data,
                timeout,
            )
            .await?;
        Ok(Value::Array(
            b.domain
                .wait_results(&ids, timeout)
                .await
                .into_iter()
                .map(result)
                .collect(),
        ))
    })
}
