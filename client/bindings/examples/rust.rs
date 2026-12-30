use a::{Error, Value};
use atelier_native as a;
fn take(reply: Value) -> Result<Value, Error> {
    reply
        .get("ok")
        .cloned()
        .ok_or_else(|| reply.to_string().into())
}
a::callback!(echo, |_, message: Value| Ok(Some(a::ok(&message["data"])?)));
fn main() -> Result<(), Error> {
    let handle = take(a::open(
        &serde_json::json!({"abi":2,"domain":"example_rust"}),
    )?)?
    .as_u64()
    .unwrap();
    let contract = serde_json::from_str(include_str!("../../example-contract.json"))?;
    take(a::handler(handle, &contract, Some(echo))?)?;
    let result = a::run(handle, None, None, None);
    take(a::close(handle)?)?;
    take(result?)?;
    Ok(())
}
