use serde_json::{json, Value};
use std::ffi::{c_char, CStr, CString};
use std::ptr::null;
use std::sync::{Condvar, LazyLock, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
type P = *mut c_char;
type Callback = unsafe extern "C" fn(u64, *const c_char) -> P;
unsafe extern "C" {
    fn atelier_version() -> u32;
    fn atelier_open(p: *const c_char) -> P;
    fn atelier_close(h: u64) -> P;
    fn atelier_free(p: P);
    fn atelier_handler(h: u64, c: *const c_char, cb: Callback) -> P;
    fn atelier_run(h: u64, o: *const c_char, s: Option<Callback>, c: Option<Callback>) -> P;
    fn atelier_begin(
        s: u64,
        t: *const c_char,
        k: *const c_char,
        b: *const c_char,
        ch: Option<Callback>,
        done: Option<Callback>,
    ) -> P;
    fn atelier_ok(v: *const c_char) -> P;
    fn atelier_fail(v: *const c_char) -> P;
}
fn cs(v: &Value) -> CString {
    CString::new(v.to_string()).unwrap()
}
unsafe fn out(p: P) -> Value {
    assert!(!p.is_null());
    let v = serde_json::from_slice(CStr::from_ptr(p).to_bytes()).unwrap();
    atelier_free(p);
    v
}
fn take(v: Value) -> Value {
    v.get("ok")
        .cloned()
        .unwrap_or_else(|| panic!("native error {v}"))
}
fn epoch_us() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_micros() as u64
}
struct Row {
    plan: u64,
    begin: u64,
    accepted: u64,
    end: u64,
    ok: bool,
}
struct State {
    base: Instant,
    wall: u64,
    round: String,
    domain: String,
    kind: String,
    rows: Vec<Row>,
    pending: usize,
    max_pending: usize,
    errors: Vec<Value>,
}
impl State {
    fn now(&self) -> u64 {
        self.wall + self.base.elapsed().as_micros() as u64
    }
}
static S: LazyLock<(Mutex<Option<State>>, Condvar)> =
    LazyLock::new(|| (Mutex::new(None), Condvar::new()));
unsafe extern "C" fn echo(_: u64, p: *const c_char) -> P {
    let v: Value = serde_json::from_slice(CStr::from_ptr(p).to_bytes()).unwrap();
    atelier_ok(cs(&v["data"]).as_ptr())
}
unsafe extern "C" fn done(_: u64, p: *const c_char) -> P {
    let v: Value = serde_json::from_slice(CStr::from_ptr(p).to_bytes()).unwrap();
    let mut guard = S.0.lock().unwrap();
    if let Some(st) = guard.as_mut() {
        let now = st.now();
        let receipt = v.get("ok");
        let mut valid = false;
        if let Some(r) = receipt {
            let d = &r["data"];
            if let Some(n) = d["seq"].as_u64() {
                let n = n as usize;
                if n < st.rows.len()
                    && st.rows[n].end == 0
                    && d["round"] == st.round
                    && d["domain"] == st.domain
                    && r["status"] == "completed"
                    && r["policy"] == st.kind.to_lowercase()
                {
                    st.rows[n].end = now;
                    st.rows[n].ok = true;
                    valid = true;
                }
            }
        }
        if !valid && st.errors.len() < 8 {
            st.errors.push(v);
        }
        st.pending = st.pending.saturating_sub(1);
        S.1.notify_all();
    }
    std::ptr::null_mut()
}
unsafe extern "C" fn load(s: u64, p: *const c_char) -> P {
    let v: Value = serde_json::from_slice(CStr::from_ptr(p).to_bytes()).unwrap();
    let d = &v["data"];
    let rate = d["rate"].as_u64().unwrap();
    let duration = d["duration_ms"].as_u64().unwrap();
    let start_at = d["start_ms"].as_u64().unwrap() * 1000;
    let target = CString::new(d["target"].as_str().unwrap()).unwrap();
    let kind = d["kind"].as_str().unwrap().to_owned();
    let k = CString::new(kind.clone()).unwrap();
    let round = d["round"].as_str().unwrap().to_owned();
    let domain = std::env::var("BENCH_DOMAIN").unwrap();
    let total = (rate * duration / 1000) as usize;
    if rate == 0 || rate > 4000 || duration > 6000 || start_at <= epoch_us() {
        return atelier_fail(cs(&json!("invalid rate or missed start")).as_ptr());
    }
    let base = Instant::now();
    let wall = epoch_us();
    {
        let mut g = S.0.lock().unwrap();
        if g.is_some() {
            return atelier_fail(cs(&json!("another benchmark running")).as_ptr());
        }
        *g = Some(State {
            base,
            wall,
            round: round.clone(),
            domain: domain.clone(),
            kind: kind.clone(),
            rows: Vec::with_capacity(total),
            pending: 0,
            max_pending: 0,
            errors: vec![],
        });
    }
    let now = || wall + base.elapsed().as_micros() as u64;
    let mut capped = false;
    for seq in 0..total {
        let plan = start_at + seq as u64 * 1_000_000 / rate;
        loop {
            let t = now();
            if t >= plan {
                break;
            }
            let delay = plan - t;
            if delay > 1300 {
                std::thread::sleep(Duration::from_micros(delay - 600));
            } else {
                std::thread::yield_now();
            }
        }
        let t = now();
        {
            let mut g = S.0.lock().unwrap();
            let st = g.as_mut().unwrap();
            if st.pending >= 4096 {
                capped = true;
                break;
            }
            st.pending += 1;
            st.max_pending = st.max_pending.max(st.pending);
            st.rows.push(Row {
                plan,
                begin: t,
                accepted: 0,
                end: 0,
                ok: false,
            });
        }
        let body =
            cs(&json!({"data":{"domain":domain,"seq":seq,"round":round},"timeout_ms":12000}));
        let r = out(atelier_begin(
            s,
            target.as_ptr(),
            k.as_ptr(),
            body.as_ptr(),
            None,
            Some(done),
        ));
        let t = now();
        let mut g = S.0.lock().unwrap();
        let st = g.as_mut().unwrap();
        if r.get("ok").is_some() {
            st.rows[seq].accepted = t;
        } else {
            st.pending = st.pending.saturating_sub(1);
            if st.errors.len() < 8 {
                st.errors.push(r);
            }
            break;
        }
    }
    let g = S.0.lock().unwrap();
    let (mut g, _) =
        S.1.wait_timeout_while(g, Duration::from_secs(15), |v| {
            v.as_ref().is_some_and(|st| st.pending > 0)
        })
        .unwrap();
    let st = g.take().unwrap();
    drop(g);
    let rows = st
        .rows
        .iter()
        .map(|r| json!([r.plan, r.begin, r.accepted, r.end, r.ok]))
        .collect::<Vec<_>>();
    let result = json!({
        "planned": total, "rows": rows, "errors": st.errors, "pending": st.pending,
        "max_pending": st.max_pending, "capped": capped,
    });
    let file = std::path::PathBuf::from(std::env::var("BENCH_ROOT").unwrap())
        .join(format!("{round}-{domain}.json"));
    std::fs::write(file, serde_json::to_vec(&result).unwrap()).unwrap();
    atelier_ok(cs(&json!({"submitted":st.rows.len(),"pending":st.pending})).as_ptr())
}
fn contract(name: &str, kinds: &[&str]) -> Value {
    let messages = kinds.iter().map(|kind| json!({
        "message_type": kind, "interaction_mode": "ordinary", "result_mode": "single",
        "params_schema": {"const": {}}, "data_schema": {"type": "object"},
        "result_schema": {"type": "object"}, "example": {"params": {}, "data": {}, "result": {}},
    })).collect::<Vec<_>>();
    json!({"name": name, "purpose": "Isolated fixed-rate latency measurement", "version": 1, "messages": messages})
}
fn main() {
    unsafe {
        assert_eq!(atelier_version() >> 16, 2);
        let name = std::env::var("BENCH_DOMAIN").unwrap();
        let h = take(out(atelier_open(
            cs(&json!({"abi":2,"domain":name})).as_ptr(),
        )))
        .as_u64()
        .unwrap();
        take(out(atelier_handler(
            h,
            cs(&contract("echo", &["Durable", "Ephemeral", "Volatile"])).as_ptr(),
            echo,
        )));
        take(out(atelier_handler(
            h,
            cs(&contract("load", &["Ephemeral"])).as_ptr(),
            load,
        )));
        let r = out(atelier_run(h, null(), None, None));
        eprintln!("run ended {r}");
        let _ = out(atelier_close(h));
    }
}
