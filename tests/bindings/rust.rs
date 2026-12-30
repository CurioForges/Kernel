use a::{Error, Value};
use atelier_native as a;
use serde_json::json;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Condvar, Mutex};
use std::time::Duration;
static SIGNAL: (Mutex<(bool, bool, Option<Value>)>, Condvar) =
    (Mutex::new((false, false, None)), Condvar::new());
fn await_signal(pred: impl Fn(&(bool, bool, Option<Value>)) -> bool) {
    let (state, cond) = &SIGNAL;
    let (state, _) = cond
        .wait_timeout_while(state.lock().unwrap(), Duration::from_secs(10), |v| !pred(v))
        .unwrap();
    assert!(pred(&state), "no progress");
}
a::callback!(work, |s, _| Ok(Some(a::reply(a::log(
    s,
    "info",
    "generated period",
    None
)?)?)));
a::callback!(done, |_, v| {
    SIGNAL.0.lock().unwrap().2 = Some(v);
    SIGNAL.1.notify_all();
    Ok(None)
});
a::callback!(chunk, |_, v| {
    assert_eq!(v, json!(7));
    SIGNAL.0.lock().unwrap().0 = true;
    SIGNAL.1.notify_all();
    await_signal(|s| s.1);
    Ok(None)
});
static SNAPSHOT: AtomicBool = AtomicBool::new(false);
static CLOSED: AtomicBool = AtomicBool::new(false);
fn take(e: Value) -> Result<Value, Error> {
    e.get("ok").cloned().ok_or_else(|| e.to_string().into())
}
a::callback!(changed, |_, v: Value| {
    if v["kind"] == "snapshot_complete" {
        SNAPSHOT.store(true, Ordering::Release);
    }
    Ok(None)
});
a::callback!(finish, |_, _| {
    CLOSED.store(true, Ordering::Release);
    Ok(None)
});
a::callback!(start, |s, _| {
    take(a::registry(s, "QueryHandlers", None)?)?;
    take(a::storage(s, "StorageQuery", None)?)?;
    take(a::logger(s, "QueryProgress", None)?)?;
    take(a::telemetry(s, "SubscribeTelemetry", None)?)?;
    take(a::notify(s, "SubscribeNotify", None)?)?;
    take(a::runtime(s, "QueryRuntime", None)?)?;
    take(a::observer(s, "SubscribeObserver", None)?)?;
    take(a::events(s, "SubscribeDomainEvents", None)?)?;
    take(a::supervisor(
        s,
        "StopDomain",
        Some(&json!({"params":{"domain":"absent_direct_test"}})),
    )?)?;
    Ok(None)
});
a::callback!(exercise, |s, v: Value| {
    if v["message_type"] == "Catalog" {
        return Ok(Some(a::reply(a::describe(s)?)?));
    }
    if v["message_type"] == "Finish" {
        return Ok(Some(a::reply(a::shutdown(s)?)?));
    }
    if v["message_type"] == "Large" {
        return Ok(Some(a::ok(&v["data"])?));
    }
    if v["message_type"] == "Fault" {
        panic!("binding panic test");
    }
    if v["message_type"] == "Ops" {
        let staging = take(a::new_staging_file(s)?)?;
        let staging = staging.as_str().unwrap();
        assert!(!std::path::Path::new(staging).is_absolute());
        std::fs::write(staging, b"binding-c4")?;
        let obj = take(a::put_object(s, "binding-c4.bin", staging)?)?;
        let reference = take(a::file_reference(s, "binding-c4.bin", None)?)?;
        assert_eq!(reference["access_path"], obj["access_path"]);
        assert!(reference.get("physical_path").is_none());
        let access = std::path::Path::new(reference["access_path"].as_str().unwrap());
        assert!(!access.is_absolute());
        assert_eq!(std::fs::read(access)?, b"binding-c4");
        take(a::storage(
            s,
            "StorageObjectDelete",
            Some(&json!({"params":{"virtual_path":"binding-c4.bin"}})),
        )?)?;
        assert!(!access.exists());
        take(a::period(s, "binding-period", Some(work))?)?;
        take(a::begin_period(
            s,
            "binding-async-period",
            Some(work),
            Some(done),
        )?)?;
        await_signal(|state| state.2.is_some());
        take(SIGNAL.0.lock().unwrap().2.take().unwrap())?;
        let op = take(a::begin(
            s,
            "direct_python.exercise",
            "Flow",
            None,
            Some(chunk),
            Some(done),
        )?)?
        .as_u64()
        .unwrap();
        await_signal(|state| state.0);
        assert_eq!(take(a::cancel(s, op)?)?, json!(true));
        await_signal(|state| state.2.is_some());
        assert_eq!(
            SIGNAL.0.lock().unwrap().2.as_ref().unwrap()["error"]["status"],
            "invocation_abandoned"
        );
        SIGNAL.0.lock().unwrap().1 = true;
        SIGNAL.1.notify_all();
        return Ok(Some(a::ok(&json!({"verified":true}))?));
    }
    assert!(SNAPSHOT.load(Ordering::Acquire));
    if v["result_mode"] == "stream" {
        take(a::emit(s, &json!(7))?)?;
    }
    if v["message_type"] == "Plain" {
        take(a::log(s, "info", "plain", None)?)?;
    }
    Ok(Some(a::reply(a::request(
        s,
        "order.echo",
        "echo",
        None,
        None,
    )?)?))
});
#[tokio::main]
async fn main() -> Result<(), Error> {
    assert_eq!(a::version() >> 16, 2);
    for _ in 0..16 {
        drop(a::ok(&json!(u64::MAX))?);
        let h0 = take(a::open(&json!({"abi":2,"domain":"binding_close_test"}))?)?
            .as_u64()
            .unwrap();
        take(a::handler(
            h0,
            &serde_json::from_str(&std::env::var("DIRECT_HANDLER")?)?,
            Some(exercise),
        )?)?;
        let one = std::thread::spawn(move || a::close(h0));
        let two = std::thread::spawn(move || a::close(h0));
        let one = one.join().unwrap()?;
        let two = two.join().unwrap()?;
        assert_ne!(one.get("ok").is_some(), two.get("ok").is_some());
    }
    let h = take(a::open(&serde_json::from_str(&std::env::var(
        "DIRECT_OPEN",
    )?)?)?)?
    .as_u64()
    .unwrap();
    take(a::handler(
        h,
        &serde_json::from_str(&std::env::var("DIRECT_HANDLER")?)?,
        Some(exercise),
    )?)?;
    take(a::on(h, "domain_event", Some(changed))?)?;
    let e = a::blocking(move || a::run(h, None, Some(start), Some(finish))).await?;
    take(a::blocking(move || a::close(h)).await?)?;
    if e["error"]["status"] == "transport_closed" {
        return Ok(());
    }
    take(e)?;
    assert!(CLOSED.load(Ordering::Acquire));
    std::fs::write(std::env::var("DIRECT_FINISHED")?, b"")?;
    Ok(())
}
