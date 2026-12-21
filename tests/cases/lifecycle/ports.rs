//! Real sockets and real SDK processes: stable public ingress across generations.
use atelier_kernel::{AtelierKernel, ContractStatus, DomainProcessSpec, KernelToDomainFrame};
use serde_json::{Value, json};
use std::{
    io::{BufRead, BufReader, ErrorKind, Read, Write},
    net::{Shutdown, TcpListener, TcpStream},
    path::PathBuf,
    sync::Mutex,
    time::{Duration, Instant},
};
static PORT_TEST_LOCK: Mutex<()> = Mutex::new(());
fn free_ports() -> (String, String) {
    // Keep both reservations alive until both addresses are chosen. The tests
    // themselves run serially so their relay processes cannot claim each
    // other's just-released ephemeral ports on Windows.
    let first = TcpListener::bind("127.0.0.1:0").unwrap();
    let second = TcpListener::bind("127.0.0.1:0").unwrap();
    (
        first.local_addr().unwrap().to_string(),
        second.local_addr().unwrap().to_string(),
    )
}
fn line(stream: &mut TcpStream) -> String {
    stream.write_all(b"ping\n").unwrap();
    let mut s = String::new();
    BufReader::new(stream.try_clone().unwrap())
        .read_line(&mut s)
        .unwrap();
    s.trim().into()
}
fn connect(address: &str, expected: &str) -> TcpStream {
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        if let Ok(mut s) = TcpStream::connect(address) {
            s.set_read_timeout(Some(Duration::from_secs(2))).unwrap();
            let mut got = String::new();
            let _ = s.write_all(b"ping\n");
            if BufReader::new(s.try_clone().unwrap())
                .read_line(&mut got)
                .is_ok()
                && got.trim() == expected
            {
                return s;
            }
        }
        assert!(
            Instant::now() < deadline,
            "public endpoint never returned {expected}"
        );
        std::thread::sleep(Duration::from_millis(20));
    }
}
#[derive(Clone, Copy, PartialEq, Eq)]
enum AfterCutover {
    StartupFailure,
    NaturalDrain,
    DrainDeadline,
}

fn exercise(node: bool, after_cutover: AfterCutover) {
    let _port_test_guard = PORT_TEST_LOCK.lock().unwrap();
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let (public, second) = free_ports();
    let py = r#"import asyncio,socketserver,threading,sys
from atelier_sdk import AtelierDomain
d=AtelierDomain('service')
@d.handler('ping', dict(purpose="Read fixture health", version=1, messages=[dict(message_type="Ping", params_schema=dict(const=dict()), data_schema=dict(const=dict()), result_schema=dict(type="object"), example=dict(params=dict(), data=dict(), result=dict()))]))
def ping(m):return {'ok':True}
class H(socketserver.StreamRequestHandler):
 def handle(self):
  while self.rfile.readline():self.wfile.write((sys.argv[1]+'\n').encode());self.wfile.flush()
servers=[]
async def start():
 if sys.argv[1]=='bad':raise RuntimeError('intentional startup failure')
 await asyncio.sleep(float(sys.argv[2]))
 for ep in d.bindings.values():
  srv=socketserver.ThreadingTCPServer((ep['host'],ep['port']),H);srv.daemon_threads=True;servers.append(srv);threading.Thread(target=srv.serve_forever,daemon=True).start()
d.run(on_start=start)
"#;
    // run() has no on_start parameter in older facades; the async API is authoritative.
    let py = py.replace(
        "d.run(on_start=start)",
        "asyncio.run(d.run_async(on_start=start))",
    );
    let js = r#"const {AtelierDomain}=require(process.argv[1]);const net=require('node:net');const d=new AtelierDomain('service');d.handler('ping',()=>({ok:true}),{purpose:"Read fixture health", version:1, messages:[{message_type:"Ping", params_schema:{const:{}}, data_schema:{const:{}}, result_schema:{type:"object"}, example:{params:{},data:{},result:{ok:true}}}]});d.runAsync({onStart:async()=>{if(process.argv[2]==='bad')throw Error('intentional startup failure');await new Promise(r=>setTimeout(r,Number(process.argv[3])*1000));for(const ep of Object.values(d.bindings)){await new Promise((resolve,reject)=>{const server=net.createServer(c=>{c.on('data',()=>c.write(process.argv[2]+'\n'));});server.once('error',reject);server.listen(ep.port,ep.host,resolve);});}}}).catch(()=>{process.exitCode=1;});"#;
    let make = |version: &str, delay: &str| -> DomainProcessSpec {
        let args = if node {
            vec![
                "-e".into(),
                js.into(),
                root.join("sdk/nodejs").to_string_lossy().into(),
                version.into(),
                delay.into(),
            ]
        } else {
            vec!["-c".into(), py.clone(), version.into(), delay.into()]
        };
        serde_json::from_value(json!({"domain_id":"service","command":if node{"node"}else if cfg!(windows){"python"}else{"python3"},"args":args,"env":{"PYTHONPATH":root.join("sdk/python").to_string_lossy()},"auto_restart":false,"ports":[{"name":"http","listen":public},{"name":"other","listen":second}]})).unwrap()
    };
    let k = AtelierKernel::new_in_memory().unwrap();
    let reader = k.attach_domain("reader");
    let runtime = || {
        let id = reader.send_one(
            vec!["kernel.runtime".into()],
            "QueryDomainAssembly",
            json!({"domain":"service"}),
            json!({}),
        );
        reader
            .drain_frames()
            .into_iter()
            .find_map(|frame| match frame {
                KernelToDomainFrame::Receipt(r)
                    if r.message_id == id && r.status == ContractStatus::Completed =>
                {
                    Some(r.data.unwrap()["domain"].clone())
                }
                _ => None,
            })
            .unwrap()
    };
    let addresses = |view: &Value| {
        let ports = view["process"]["active_managed_ports"].as_array().unwrap();
        assert_eq!(ports.len(), 2, "{view}");
        let mut internal = Vec::new();
        for (port, (name, listen)) in ports.iter().zip([("http", &public), ("other", &second)]) {
            assert_eq!(port["name"], name);
            assert_eq!(port["service_listen"], listen.as_str());
            let bind = port["internal_bind"].as_str().unwrap();
            assert!(bind.starts_with("127.0.0.1:"));
            assert_ne!(bind, listen);
            internal.push(bind.to_owned());
        }
        internal
    };
    k.supervisor()
        .spawn_process_domain(make("old", "0.25"))
        .unwrap();
    let old = k.supervisor().get_pid("service").unwrap();
    assert_eq!(runtime()["process"]["active_managed_ports"], json!([]));
    let mut held = connect(&public, "old");
    let held_other = connect(&second, "old");
    let held_other = (after_cutover != AfterCutover::StartupFailure).then_some(held_other);
    let old_view = runtime();
    let old_bindings = addresses(&old_view);
    let _ = connect(&old_bindings[0], "old");
    let update_started = Instant::now();
    std::thread::scope(|scope| {
        let spec = make("new", "0.5");
        let update = scope.spawn(|| {
            k.supervisor()
                .update_process_domain("service", Some(spec), None, Duration::from_secs(5))
                .unwrap()
        });
        std::thread::sleep(Duration::from_millis(100));
        assert_eq!(line(&mut held), "old");
        let _ = connect(&public, "old");
        assert_eq!(runtime()["instance_id"], old_view["instance_id"]);
        let result = update.join().unwrap();
        assert_ne!(result.new_pid, old);
    });
    let update_returned = Instant::now();
    let mut fresh = connect(&public, "new");
    let new_view = runtime();
    let new_bindings = addresses(&new_view);
    assert_ne!(new_view["instance_id"], old_view["instance_id"]);
    assert_ne!(new_bindings, old_bindings);
    let _ = connect(&new_bindings[0], "new");
    assert_eq!(
        line(&mut held),
        "old",
        "existing connection must remain on old generation"
    );
    let _ = connect(&second, "new");
    let old_instance = old_view["instance_id"].as_u64().unwrap();
    if after_cutover == AfterCutover::NaturalDrain {
        let mut held_other = held_other.unwrap();
        // End one old connection but leave a real stream on the other public
        // listener. Both ports must contribute to old generation retirement.
        held.shutdown(Shutdown::Write).unwrap();
        assert_eq!(held.read(&mut [0]).unwrap(), 0);
        drop(held);
        assert_eq!(line(&mut held_other), "old");
        assert!(
            k.router()
                .is_valid_instance_for_domain("service", old_instance)
        );
        assert_eq!(line(&mut fresh), "new");
        held_other.shutdown(Shutdown::Write).unwrap();
        assert_eq!(held_other.read(&mut [0]).unwrap(), 0);
        drop(held_other);

        let deadline = Instant::now() + Duration::from_secs(8);
        while k
            .router()
            .is_valid_instance_for_domain("service", old_instance)
        {
            assert!(
                Instant::now() < deadline,
                "old route did not retire after both clients closed"
            );
            std::thread::sleep(Duration::from_millis(20));
        }
        assert!(update_started.elapsed() < Duration::from_secs(30));
        assert_eq!(line(&mut fresh), "new");
        let _ = connect(&second, "new");
        return;
    }
    if after_cutover == AfterCutover::DrainDeadline {
        let mut held_other = held_other.unwrap();
        // Both accepted streams still speak to the old generation shortly
        // before the 30-second deadline. No client voluntarily closes afterward.
        std::thread::sleep(
            (update_started + Duration::from_secs(25)).saturating_duration_since(Instant::now()),
        );
        assert_eq!(line(&mut held), "old");
        assert_eq!(line(&mut held_other), "old");
        let local_deadline = update_returned + Duration::from_secs(40);
        std::thread::scope(|scope| {
            let wait = |mut stream: TcpStream| {
                let remaining = local_deadline.saturating_duration_since(Instant::now());
                assert!(!remaining.is_zero());
                stream.set_read_timeout(Some(remaining)).unwrap();
                let terminal = stream.read(&mut [0]);
                (Instant::now(), terminal)
            };
            let first = scope.spawn(move || wait(held));
            let second = scope.spawn(move || wait(held_other));
            assert_eq!(line(&mut fresh), "new");
            for (observed_at, read) in [first.join().unwrap(), second.join().unwrap()] {
                assert!(
                    observed_at >= update_started + Duration::from_secs(28),
                    "old stream closed before the retirement timeout"
                );
                assert!(
                    observed_at <= update_returned + Duration::from_secs(35),
                    "retirement missed its deadline"
                );
                // Read timeout is only a harness watchdog. The server must
                // wake both actual blocked reads with EOF or reset.
                match read {
                    Ok(0) => {}
                    Err(e)
                        if matches!(
                            e.kind(),
                            ErrorKind::ConnectionReset | ErrorKind::ConnectionAborted
                        ) => {}
                    other => panic!("old TCP connection did not close on retirement: {other:?}"),
                }
            }
        });
        assert!(
            !k.router()
                .is_valid_instance_for_domain("service", old_instance)
        );
        assert_eq!(line(&mut fresh), "new");
        let _ = connect(&public, "new");
        return;
    }
    let current = k.supervisor().get_pid("service");
    let err = k.supervisor().update_process_domain(
        "service",
        Some(make("bad", "0")),
        None,
        Duration::from_secs(2),
    );
    assert!(
        err.as_ref()
            .unwrap_err()
            .to_string()
            .contains("intentional startup failure"),
        "startup error was not propagated: {err:?}"
    );
    assert_eq!(k.supervisor().get_pid("service"), current);
    assert_eq!(line(&mut fresh), "new");
    let _ = connect(&public, "new");
    #[cfg(target_os = "linux")]
    {
        let needle = format!("--port-relay {}", public);
        let mut relay_pid = None;
        for entry in std::fs::read_dir("/proc").unwrap().flatten() {
            if let Ok(cmd) = std::fs::read(entry.path().join("cmdline")) {
                let cmd = String::from_utf8_lossy(&cmd).replace('\0', " ");
                if cmd.ends_with(&(needle.clone() + " ")) {
                    relay_pid = entry
                        .file_name()
                        .to_str()
                        .and_then(|n| n.parse::<u32>().ok());
                    break;
                }
            }
        }
        let relay_pid = relay_pid.expect("relay process not found");
        assert!(
            std::process::Command::new("kill")
                .args(["-9", &relay_pid.to_string()])
                .status()
                .unwrap()
                .success()
        );
        let _ = connect(&public, "new");
        assert_eq!(k.supervisor().get_pid("service"), current);
    }
    drop(held);
    std::thread::sleep(Duration::from_millis(150));
    #[cfg(target_os = "linux")]
    assert!(
        !std::path::Path::new(&format!("/proc/{old}")).exists(),
        "old generation was not drained/reaped"
    );
    k.supervisor().stop_process_domain("service");
    let stopped = runtime();
    assert_eq!(stopped["status"], "Stopped");
    assert_eq!(stopped["process"]["active_managed_ports"], json!([]));
    assert_eq!(stopped["process"]["ports"].as_array().unwrap().len(), 2);

    k.supervisor().detach_process_domain("service");
    assert!(k.supervisor().get_spec("service").is_none());
    k.supervisor()
        .spawn_process_domain(make("remounted", "0"))
        .unwrap();
    let _ = connect(&public, "remounted");
    let _ = connect(&second, "remounted");
    drop(k);
    assert!(
        TcpListener::bind(&public).is_ok(),
        "public port not released with host"
    );
}
#[test]
fn python_ports_survive_updates_and_failed_startup() {
    exercise(false, AfterCutover::StartupFailure)
}
#[test]
fn managed_tcp_closes_held_stream_at_rolling_drain_deadline() {
    exercise(false, AfterCutover::DrainDeadline)
}
#[test]
fn managed_tcp_retires_after_both_old_clients_drain_before_deadline() {
    exercise(false, AfterCutover::NaturalDrain)
}
#[test]
fn node_ports_survive_updates_and_failed_startup() {
    exercise(true, AfterCutover::StartupFailure)
}

#[test]
fn managed_tcp_preserves_half_close_in_both_directions() {
    exercise_half_close("127.0.0.1:0");
}

#[test]
fn managed_tcp_ipv6_loopback_uses_the_same_stream_contract() {
    exercise_half_close("[::1]:0");
}

fn exercise_half_close(reservation_address: &str) {
    let _port_test_guard = PORT_TEST_LOCK.lock().unwrap();
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let reservation = TcpListener::bind(reservation_address).unwrap();
    let public = reservation.local_addr().unwrap();
    drop(reservation);
    let ledger = tempfile::tempdir().unwrap();
    let reply = ledger.path().join("upstream-received.bin");
    let script = r#"import asyncio, pathlib, socket, socketserver, sys, threading
from atelier_sdk import AtelierDomain
d=AtelierDomain('half_close')
@d.handler('ping', dict(purpose="Read fixture health", version=1, messages=[dict(message_type="Ping", params_schema=dict(const=dict()), data_schema=dict(const=dict()), result_schema=dict(type="object"), example=dict(params=dict(), data=dict(), result=dict()))]))
def ping(m):return {'ok':True}
class H(socketserver.StreamRequestHandler):
 def handle(self):
  self.request.settimeout(5)
  mode=self.rfile.read(1)
  if mode==b'p':
   self.wfile.write(b'ready\n')
  elif mode==b'c':
   data=self.rfile.read()
   self.wfile.write(b'after EOF:'+data)
   self.request.shutdown(socket.SHUT_WR)
  elif mode==b's':
   self.wfile.write(b'server first')
   self.request.shutdown(socket.SHUT_WR)
   data=self.rfile.read()
   path=pathlib.Path(sys.argv[1])
   temporary=path.with_suffix('.tmp')
   temporary.write_bytes(data)
   temporary.replace(path)
servers=[]
async def start():
 ep=d.bindings['stream']
 srv=socketserver.ThreadingTCPServer((ep['host'],ep['port']),H)
 srv.daemon_threads=True
 servers.append(srv)
 threading.Thread(target=srv.serve_forever,daemon=True).start()
asyncio.run(d.run_async(on_start=start))
"#;
    let spec = serde_json::from_value(json!({
        "domain_id":"half_close",
        "command":if cfg!(windows){"python"}else{"python3"},
        "args":["-c", script, reply.to_str().unwrap()],
        "env":{"PYTHONPATH":root.join("sdk/python").to_string_lossy()},
        "auto_restart":false,
        "ports":[{"name":"stream","listen":public.to_string()}]
    }))
    .unwrap();
    let k = AtelierKernel::new_in_memory().unwrap();
    k.supervisor().spawn_process_domain(spec).unwrap();
    let ready = connect(&public.to_string(), "ready");
    assert_eq!(ready.peer_addr().unwrap(), public);
    drop(ready);
    let open = || {
        let stream = TcpStream::connect(public).unwrap();
        assert_eq!(stream.peer_addr().unwrap(), public);
        let timeout = Some(Duration::from_secs(5));
        stream.set_read_timeout(timeout).unwrap();
        stream.set_write_timeout(timeout).unwrap();
        stream
    };

    let mut client_first = open();
    client_first.write_all(b"crequest\0\xff").unwrap();
    client_first.shutdown(Shutdown::Write).unwrap();
    let mut received = Vec::new();
    client_first.read_to_end(&mut received).unwrap();
    assert_eq!(received, b"after EOF:request\0\xff");

    let mut server_first = open();
    server_first.write_all(b"s").unwrap();
    received.clear();
    server_first.read_to_end(&mut received).unwrap();
    assert_eq!(received, b"server first");
    server_first.write_all(b"reply\0\xfe").unwrap();
    server_first.shutdown(Shutdown::Write).unwrap();
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        match std::fs::read(&reply) {
            Ok(bytes) => {
                assert_eq!(bytes, b"reply\0\xfe");
                break;
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                assert!(Instant::now() < deadline, "upstream did not receive reply");
                std::thread::sleep(Duration::from_millis(20));
            }
            Err(error) => panic!("cannot read upstream receipt: {error}"),
        }
    }
}

#[test]
fn managed_tcp_retries_after_external_bind_owner_releases_port() {
    exercise_bind_conflict("127.0.0.1:0", false);
}

#[test]
fn managed_tcp_native_ipv6_port_reuses_address_after_contention() {
    exercise_bind_conflict("[::1]:0", false);
}

#[test]
fn managed_tcp_native_ipv6_wildcard_matches_host_family_reachability() {
    exercise_bind_conflict("[::]:0", true);
}

fn exercise_bind_conflict(reservation: &str, wildcard: bool) {
    use std::net::{Ipv4Addr, Ipv6Addr, SocketAddr};

    let _guard = PORT_TEST_LOCK.lock().unwrap();
    let occupied = TcpListener::bind(reservation).unwrap();
    let public = occupied.local_addr().unwrap();
    let primary = if wildcard {
        SocketAddr::from((Ipv6Addr::LOCALHOST, public.port()))
    } else {
        public
    };
    let secondary = SocketAddr::from((Ipv4Addr::LOCALHOST, public.port()));
    // The product follows the host's native IPv6 socket default. A wildcard
    // does not promise IPv4 reachability on hosts whose default is IPv6-only.
    // The only destinations contacted by the fixture are loopback addresses.
    let native_accepts_v4 = wildcard
        && match TcpStream::connect_timeout(&secondary, Duration::from_secs(1)) {
            Ok(client) => {
                let (mut accepted, _) = occupied.accept().unwrap();
                client.shutdown(Shutdown::Write).unwrap();
                accepted
                    .set_read_timeout(Some(Duration::from_secs(2)))
                    .unwrap();
                assert_eq!(accepted.read(&mut [0]).unwrap(), 0);
                drop(accepted);
                drop(client);
                true
            }
            Err(error)
                if matches!(
                    error.kind(),
                    ErrorKind::ConnectionRefused | ErrorKind::TimedOut
                ) =>
            {
                false
            }
            Err(error) => panic!("unexpected native IPv4 reachability result: {error:?}"),
        };
    let native_error = TcpListener::bind(public).unwrap_err();
    assert_eq!(native_error.kind(), ErrorKind::AddrInUse);
    let scratch = tempfile::tempdir().unwrap();
    let marker = scratch.path().join("domain-started");
    let script = r#"import asyncio, pathlib, socketserver, sys, threading
from atelier_sdk import AtelierDomain
pathlib.Path(sys.argv[1]).write_text('started', encoding='ascii')
d=AtelierDomain('contention')
@d.handler('ping', dict(purpose="Read fixture health", version=1, messages=[dict(message_type="Ping", params_schema=dict(const=dict()), data_schema=dict(const=dict()), result_schema=dict(type="object"), example=dict(params=dict(), data=dict(), result=dict()))]))
def ping(m): return {'ok': True}
class H(socketserver.StreamRequestHandler):
 def handle(self):
  if self.rfile.readline() == b'ping\n':
   self.wfile.write(b'after-release\n')
servers=[]
async def start():
 ep=d.bindings['stream']
 srv=socketserver.ThreadingTCPServer((ep['host'],ep['port']), H)
 srv.daemon_threads=True
 servers.append(srv)
 threading.Thread(target=srv.serve_forever, daemon=True).start()
asyncio.run(d.run_async(on_start=start))
"#;
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let spec: DomainProcessSpec = serde_json::from_value(json!({
        "domain_id":"contention",
        "command":if cfg!(windows){"python"}else{"python3"},
        "args":["-c",script,marker.to_str().unwrap()],
        "env":{"PYTHONPATH":root.join("sdk/python").to_string_lossy()},
        "auto_restart":false,
        "ports":[{"name":"stream","listen":public.to_string()}],
    }))
    .unwrap();
    let kernel = AtelierKernel::new_in_memory().unwrap();
    let supervisor = kernel.supervisor();
    let err = supervisor.spawn_process_domain(spec.clone()).unwrap_err();
    assert!(
        matches!(err, atelier_kernel::supervisor::SupervisorError::SpawnFailed { ref domain, .. } if domain == "contention"),
        "{err:?}"
    );
    assert!(supervisor.get_pid("contention").is_none());
    assert!(
        !marker.exists(),
        "the domain must not run before public bind"
    );
    assert_eq!(
        TcpListener::bind(public).unwrap_err().kind(),
        ErrorKind::AddrInUse
    );
    drop(occupied);

    let pid = supervisor.spawn_process_domain(spec).unwrap();
    let through_relay = connect(&primary.to_string(), "after-release");
    assert_eq!(through_relay.peer_addr().unwrap(), primary);
    if wildcard {
        if native_accepts_v4 {
            let also_through_relay = connect(&secondary.to_string(), "after-release");
            assert_eq!(also_through_relay.peer_addr().unwrap(), secondary);
        } else {
            let error = TcpStream::connect_timeout(&secondary, Duration::from_secs(1)).unwrap_err();
            assert!(
                matches!(
                    error.kind(),
                    ErrorKind::ConnectionRefused | ErrorKind::TimedOut
                ),
                "{error:?}"
            );
        }
    }
    assert_eq!(supervisor.get_pid("contention"), Some(pid));
    assert_eq!(std::fs::read_to_string(marker).unwrap(), "started");
    drop(through_relay);
    assert!(supervisor.detach_process_domain("contention"));
}
