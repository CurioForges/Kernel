use atelier_native as a;
use a::{Error,Owned,Value};
use serde_json::json;
use std::sync::atomic::{AtomicBool,Ordering};
static SNAPSHOT:AtomicBool=AtomicBool::new(false);
static CLOSED:AtomicBool=AtomicBool::new(false);
fn take(e:Value)->Result<Value,Error>{
    e.get("ok").cloned().ok_or_else(||e.to_string().into())
}
fn marker(e:Value)->Result<Owned,Error>{
    if let Some(v)=e.get("ok"){a::ok(v)}else{a::fail(&e["error"])}
}
a::callback!(changed, |_,v:Value|{if v["kind"]=="snapshot_complete"{SNAPSHOT.store(true,Ordering::Release);}Ok(None)});
a::callback!(finish, |_,_|{CLOSED.store(true,Ordering::Release);Ok(None)});
a::callback!(start, |s,_| {
    take(a::registry(s,"QueryHandlers",None)?)?;
    take(a::storage(s,"StorageQuery",None)?)?;
    take(a::logger(s,"QueryProgress",None)?)?;
    take(a::telemetry(s,"SubscribeTelemetry",None)?)?;
    take(a::notify(s,"SubscribeNotify",None)?)?;
    take(a::runtime(s,"QueryRuntime",None)?)?;
    take(a::observer(s,"SubscribeObserver",None)?)?;
    take(a::events(s,"SubscribeDomainEvents",None)?)?;
    take(a::supervisor(s,"StopDomain",Some(&json!({"params":{"domain":"absent_direct_test"}})))?)?;
    Ok(None)
});
a::callback!(exercise, |s,v:Value| {
    if v["message_type"]=="Catalog"{return Ok(Some(marker(a::describe(s)?)?));}
    if v["message_type"]=="Finish"{return Ok(Some(marker(a::shutdown(s)?)?));}
    assert!(SNAPSHOT.load(Ordering::Acquire));
    if v["result_mode"]=="stream"{take(a::emit(s,&json!(7))?)?;}
    Ok(Some(marker(a::request(s,"order.echo","echo",None,None)?)?))
});
fn main()->Result<(),Error>{
    assert_eq!(a::version()>>16,2);
    let h=take(a::open(&serde_json::from_str(&std::env::var("DIRECT_OPEN")?)?)?)?.as_u64().unwrap();
    take(a::handler(h,&serde_json::from_str(&std::env::var("DIRECT_HANDLER")?)?,Some(exercise))?)?;
    take(a::on(h,"domain_event",Some(changed))?)?;
    let e=a::run(h,None,Some(start),Some(finish))?;
    take(a::close(h)?)?;
    if e["error"]["status"]=="transport_closed"{return Ok(());}
    take(e)?;
    assert!(CLOSED.load(Ordering::Acquire));
    std::fs::write(std::env::var("DIRECT_FINISHED")?,b"")?;
    Ok(())
}
