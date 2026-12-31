pub use serde_json::Value;
use std::ffi::{c_char, CStr, CString};
pub type Error = Box<dyn std::error::Error + Send + Sync>;
pub type Callback = unsafe extern "C" fn(u64, *const c_char) -> *mut c_char;
pub mod raw {
    use super::*;
    extern "C" {
        // @RAW@
    }
}
pub struct Owned(*mut c_char);
impl Owned {
    fn new(p: *mut c_char) -> Result<Self, Error> {
        if p.is_null() {
            Err("NULL native output".into())
        } else {
            Ok(Self(p))
        }
    }
    pub fn transfer(mut self) -> *mut c_char {
        let p = self.0;
        self.0 = std::ptr::null_mut();
        p
    }
}
impl Drop for Owned {
    fn drop(&mut self) {
        unsafe { raw::atelier_free(self.0) }
    }
}
fn take(p: *mut c_char) -> Result<Value, Error> {
    let value = Owned::new(p)?;
    Ok(serde_json::from_slice(
        unsafe { CStr::from_ptr(value.0) }.to_bytes(),
    )?)
}
fn required_text(v: &str) -> Result<Option<CString>, Error> {
    Ok(Some(CString::new(v)?))
}
fn optional_text(v: Option<&str>) -> Result<Option<CString>, Error> {
    v.map(CString::new).transpose().map_err(Into::into)
}
fn required_json(v: &Value) -> Result<Option<CString>, Error> {
    required_text(&v.to_string())
}
fn optional_json(v: Option<&Value>) -> Result<Option<CString>, Error> {
    v.map(|v| CString::new(v.to_string()))
        .transpose()
        .map_err(Into::into)
}
/// Convert the decoded native envelope to a native-owned callback result.
pub fn reply(envelope: Value) -> Result<Owned, Error> {
    if let Some(v) = envelope.get("ok") {
        ok(v)
    } else if let Some(v) = envelope.get("error") {
        fail(v)
    } else {
        Err("not a native result envelope".into())
    }
}
/// Callbacks are direct static C functions; no dispatch table. Copy the payload before returning.
pub unsafe fn callback_boundary<F>(scope: u64, data: *const c_char, f: F) -> *mut c_char
where
    F: FnOnce(u64, Value) -> Result<Option<Owned>, Error>,
{
    let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        let v = serde_json::from_slice(CStr::from_ptr(data).to_bytes())?;
        f(scope, v)
    }));
    match result {
        Ok(Ok(v)) => v.map_or(std::ptr::null_mut(), Owned::transfer),
        Ok(Err(e)) => {
            fail(&Value::String(e.to_string())).map_or(std::ptr::null_mut(), Owned::transfer)
        }
        Err(_) => fail(&Value::String("handler panic".into()))
            .map_or(std::ptr::null_mut(), Owned::transfer),
    }
}
#[macro_export]
macro_rules! callback {
    ($name:ident, $f:expr) => {
        unsafe extern "C" fn $name(
            scope: u64,
            data: *const std::ffi::c_char,
        ) -> *mut std::ffi::c_char {
            $crate::callback_boundary(scope, data, $f)
        }
    };
}
/// Optional Tokio adapter for the same blocking native calls. No second runtime,
/// event pump or dispatcher is constructed by the binding.
#[cfg(feature = "tokio")]
pub async fn blocking<T, F>(f: F) -> Result<T, Error>
where
    T: Send + 'static,
    F: FnOnce() -> Result<T, Error> + Send + 'static,
{
    tokio::task::spawn_blocking(f).await?
}
// @METHODS@
