use std::ffi::{c_char, CStr, CString};
use std::ptr::null;
use std::sync::atomic::{AtomicBool, Ordering};
type Input = *const c_char;
type Output = *mut c_char;
type Callback = unsafe extern "C" fn(u64, Input) -> Output;
unsafe extern "C" {
    fn atelier_version() -> u32;
    fn atelier_open(config: Input) -> Output;
    fn atelier_shutdown(s: u64) -> Output;
    fn atelier_close(h: u64) -> Output;
    fn atelier_free(p: Output);
    fn atelier_handler(h: u64, contract: Input, cb: Callback) -> Output;
    fn atelier_on(h: u64, event: Input, cb: Callback) -> Output;
    fn atelier_run(h: u64, opts: Input, start: Callback, close: Option<Callback>) -> Output;
    fn atelier_request(
        s: u64,
        target: Input,
        kind: Input,
        body: Input,
        chunk: Option<Callback>,
    ) -> Output;
    fn atelier_describe(s: u64) -> Output;
    fn atelier_log(s: u64, level: Input, message: Input, fields: Input) -> Output;
    fn atelier_emit(s: u64, value: Input) -> Output;
    fn atelier_fail(value: Input) -> Output;
    fn atelier_registry(s: u64, operation: Input, input: Input) -> Output;
    fn atelier_storage(s: u64, operation: Input, input: Input) -> Output;
    fn atelier_logger(s: u64, operation: Input, input: Input) -> Output;
    fn atelier_telemetry(s: u64, operation: Input, input: Input) -> Output;
    fn atelier_notify(s: u64, operation: Input, input: Input) -> Output;
    fn atelier_runtime(s: u64, operation: Input, input: Input) -> Output;
    fn atelier_observer(s: u64, operation: Input, input: Input) -> Output;
    fn atelier_events(s: u64, operation: Input, input: Input) -> Output;
    fn atelier_supervisor(s: u64, operation: Input, input: Input) -> Output;
}
static CLOSED: AtomicBool = AtomicBool::new(false);
unsafe extern "C" fn finish(_: u64, _: Input) -> Output {
    CLOSED.store(true, Ordering::Release);
    std::ptr::null_mut()
}
static SNAPSHOT: AtomicBool = AtomicBool::new(false);
unsafe fn check(p: Output) -> String {
    assert!(!p.is_null());
    let result = CStr::from_ptr(p).to_str().unwrap().to_owned();
    atelier_free(p);
    assert!(result.starts_with("{\"ok\":"), "{result}");
    result
}
unsafe extern "C" fn changed(_: u64, msg: Input) -> Output {
    if CStr::from_ptr(msg)
        .to_str()
        .unwrap()
        .contains("\"kind\":\"snapshot_complete\"")
    {
        SNAPSHOT.store(true, Ordering::Release);
    }
    std::ptr::null_mut()
}
unsafe extern "C" fn start(s: u64, _: Input) -> Output {
    check(atelier_registry(s, c"QueryHandlers".as_ptr(), null()));
    check(atelier_storage(s, c"StorageQuery".as_ptr(), null()));
    check(atelier_logger(s, c"QueryProgress".as_ptr(), null()));
    check(atelier_telemetry(s, c"SubscribeTelemetry".as_ptr(), null()));
    check(atelier_notify(s, c"SubscribeNotify".as_ptr(), null()));
    check(atelier_runtime(s, c"QueryRuntime".as_ptr(), null()));
    check(atelier_observer(s, c"SubscribeObserver".as_ptr(), null()));
    check(atelier_events(s, c"SubscribeDomainEvents".as_ptr(), null()));
    check(atelier_supervisor(
        s,
        c"StopDomain".as_ptr(),
        cr#"{"params":{"domain":"absent_direct_test"}}"#.as_ptr(),
    ));
    std::ptr::null_mut()
}
unsafe extern "C" fn exercise(s: u64, input: Input) -> Output {
    let msg = CStr::from_ptr(input).to_str().unwrap();
    if msg.contains("\"message_type\":\"Catalog\"") {
        return atelier_describe(s);
    }
    if msg.contains("\"message_type\":\"Finish\"") {
        return atelier_shutdown(s);
    }
    if !SNAPSHOT.load(Ordering::Acquire) {
        return atelier_fail(c"\"missing snapshot\"".as_ptr());
    }
    if msg.contains("\"result_mode\":\"stream\"") {
        check(atelier_emit(s, c"7".as_ptr()));
    }
    if msg.contains("\"message_type\":\"Plain\"") {
        check(atelier_log(s, c"info".as_ptr(), c"plain".as_ptr(), null()));
    }
    atelier_request(s, c"order.echo".as_ptr(), c"echo".as_ptr(), null(), None)
}
fn main() {
    unsafe {
        assert!(atelier_version() >= 0x20000);
        let config = CString::new(std::env::var("DIRECT_OPEN").unwrap()).unwrap();
        let contract = CString::new(std::env::var("DIRECT_HANDLER").unwrap()).unwrap();
        let opened = check(atelier_open(config.as_ptr()));
        let h = opened[6..opened.len() - 1].parse().unwrap();
        check(atelier_handler(h, contract.as_ptr(), exercise));
        check(atelier_on(h, c"domain_event".as_ptr(), changed));
        let result = atelier_run(h, null(), start, Some(finish));
        if !result.is_null()
            && CStr::from_ptr(result)
                .to_string_lossy()
                .contains(r#""status":"transport_closed""#)
        {
            atelier_free(result);
            check(atelier_close(h));
            return; // retired generation, no finish marker
        }
        check(result);
        check(atelier_close(h));
        assert!(CLOSED.load(Ordering::Acquire));
        std::fs::write(std::env::var("DIRECT_FINISHED").unwrap(), b"").unwrap();
    }
}
