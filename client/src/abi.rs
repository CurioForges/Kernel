//! Public callback interface over the shared Rust client.
mod direct;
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
}
struct Bridge {
    domain: AtelierDomain,
    operations: Mutex<HashMap<u64, oneshot::Sender<()>>>,
    closed: watch::Sender<bool>,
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
#[no_mangle]
pub extern "C" fn atelier_version() -> u32 {
    0x0002_0000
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
        if options["abi"] != 2 {
            return Err(invalid("unsupported ABI major"));
        }
        let domain = AtelierDomain::new(string(&options, "domain")?);
        let bridge = Arc::new(Bridge {
            domain,
            operations: Mutex::default(),
            closed: watch::channel(false).0,
        });
        let runtime = Builder::new_multi_thread()
            .worker_threads(2)
            .enable_all()
            .build()
            .map_err(|e| DomainRequestError::local("runtime_error", json!(e.to_string())))?;
        let id = ticket();
        CLIENTS
            .lock()
            .unwrap()
            .insert(id, Arc::new(Client { runtime, bridge }));
        Ok(json!(id))
    })
}

#[no_mangle]
pub extern "C" fn atelier_close(handle: u64) -> *mut c_char {
    boundary(|| {
        let client = CLIENTS.lock().unwrap().remove(&handle).ok_or_else(closed)?;
        client.bridge.closed.send_replace(true);
        client.bridge.domain.shutdown();
        direct::release_captures(handle);
        Ok(Value::Null)
    })
}

impl Bridge {
    fn operation(&self) -> (u64, oneshot::Receiver<()>) {
        let id = ticket();
        let (tx, rx) = oneshot::channel();
        self.operations.lock().unwrap().insert(id, tx);
        (id, rx)
    }

    fn cancel(&self, id: u64) -> bool {
        self.operations
            .lock()
            .unwrap()
            .remove(&id)
            .is_some_and(|s| s.send(()).is_ok())
    }

    async fn complete(
        &self,
        id: u64,
        rx: oneshot::Receiver<()>,
        action: impl Future<Output = Result<Value>>,
    ) -> Value {
        let answer = tokio::select! {
            biased;
            _ = rx => Err(DomainRequestError::local("invocation_abandoned",json!({"outcome":"unknown"}))),
            value = action => value,
        };
        self.operations.lock().unwrap().remove(&id);
        result(answer)
    }

    async fn closing(&self) {
        let _ = self.closed.subscribe().wait_for(|done| *done).await;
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

#[cfg(test)]
#[test]
fn distributed_metadata_matches_exports() {
    let metadata: serde_json::Value =
        serde_json::from_str(include_str!(concat!(env!("OUT_DIR"), "/atelier-abi.json"))).unwrap();
    assert_eq!(
        metadata["abi_major"],
        serde_json::json!(atelier_version() >> 16)
    );
    assert_eq!(metadata["package_version"], env!("CARGO_PKG_VERSION"));
    assert_eq!(
        include_str!(concat!(env!("OUT_DIR"), "/atelier-abi.json")),
        include_str!("../include/atelier-abi.json").replace("\r\n", "\n")
    );
}
