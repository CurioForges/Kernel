// Linked against the distributed native library only.
use std::ffi::{c_char, CStr, CString};

unsafe extern "C" {
    fn atelier_version() -> u32;
    fn atelier_open(input: *const c_char) -> *mut c_char;
    fn atelier_call(handle: u64, input: *const c_char) -> *mut c_char;
    fn atelier_next(handle: u64) -> *mut c_char;
    fn atelier_close(handle: u64) -> *mut c_char;
    fn atelier_free(output: *mut c_char);
}
unsafe fn take(p: *mut c_char) -> String {
    assert!(!p.is_null());
    let s = unsafe { CStr::from_ptr(p) }.to_str().unwrap().to_owned();
    unsafe { atelier_free(p) };
    s
}
// The fixed fixture uses only one numeric id, with empty params and data.
fn number(s: &str, field: &str) -> u64 {
    let (_, value) = s.split_once(field).unwrap();
    value
        .split(|c: char| !c.is_ascii_digit())
        .next()
        .unwrap()
        .parse()
        .unwrap()
}
unsafe fn vectors() {
    use std::io::{self, BufRead};
    let mut lines = io::stdin().lock().lines().map(Result::unwrap);
    let config = CString::new(lines.next().unwrap()).unwrap();
    println!("R{}", take(atelier_open(config.as_ptr())));
    let h: u64 = lines.next().unwrap().parse().unwrap();
    let reader = std::thread::spawn(move || loop {
        let event = take(atelier_next(h));
        println!("E{event}");
        if !event.starts_with("{\"ok\":") {
            break;
        }
    });
    for line in lines {
        let command = CString::new(line).unwrap();
        println!("R{}", take(atelier_call(h, command.as_ptr())));
    }
    println!("R{}", take(atelier_close(h)));
    reader.join().unwrap();
}

fn main() {
    unsafe {
        assert_eq!(atelier_version() >> 16, 1);
        if std::env::args().nth(1).as_deref() == Some("--vectors") {
            return vectors();
        }
        let config = CString::new(std::env::var("PROBE_OPEN").unwrap()).unwrap();
        let h = number(&take(atelier_open(config.as_ptr())), "\"ok\":");
        let call = |s: &str| take(atelier_call(h, CString::new(s).unwrap().as_ptr()));
        call(r#"{"op":"run","async":true}"#);
        loop {
            let e = take(atelier_next(h));
            if !e.contains("\"event\":\"handler\"") {
                break;
            }
            let id = number(&e, "\"id\":");
            let command = std::env::var("PROBE_CALL").unwrap();
            let cmd = format!("{{\"context\":{id},{}", &command[1..]);
            let answer = if command.contains("open_session") {
                assert!(call(r#"{"op":"subscribe_domain_events"}"#).contains("subscription_id"));
                let opened = call(&cmd);
                let sid = opened
                    .split_once("\"session_id\":\"")
                    .unwrap()
                    .1
                    .split('"')
                    .next()
                    .unwrap();
                let job = number(
                    &call(&format!(
                        r#"{{"op":"request","target":"peer.values","message_type":"Values","session_id":"{sid}","stream":true,"async":true}}"#
                    )),
                    "\"ok\":",
                );
                for value in [7, 9] {
                    let chunk = take(atelier_next(h));
                    assert!(
                        chunk.contains("\"event\":\"chunk\"")
                            && chunk.contains(&format!("\"data\":{value},"))
                    );
                    let token = number(&chunk, "\"id\":");
                    assert_eq!(
                        call(&format!(r#"{{"op":"reply","id":{token}}}"#)),
                        r#"{"ok":null}"#
                    );
                }
                let result = take(atelier_next(h));
                assert_eq!(number(&result, "\"id\":"), job);
                assert!(result.contains("\"status\":\"completed\""));
                call(&format!(
                    r#"{{"op":"close_session","target":"peer.values","session_id":"{sid}"}}"#
                ))
            } else {
                call(&cmd)
            };
            assert_eq!(
                call(&format!(r#"{{"op":"reply","id":{id},"data":{answer}}}"#)),
                r#"{"ok":null}"#
            );
        }
        take(atelier_close(h));
    }
}
