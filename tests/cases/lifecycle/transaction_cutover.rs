//! TX-06 exercises real SDK processes, named domain endpoints and TCP relays.
use super::*;
use crate::{AtelierKernel, ContractStatus, DomainPipeClient};
use std::io::{BufRead, BufReader, Write};
use std::net::{Shutdown, TcpStream};
use std::path::Path;

static CUTOVER_TEST: Mutex<()> = Mutex::new(());

const SDK: &str = r#"
import asyncio,socketserver,sys,threading
from atelier_sdk import AtelierDomain
name,tag=sys.argv[1:3]
d=AtelierDomain(name)
binding=[]
permit=asyncio.Event()
schema=dict(type='object') if tag!='bad_contract' else dict(type='not_a_json_schema_type')
contract=dict(purpose=tag,version=1,messages=[dict(message_type="Ping",params_schema=dict(const={}),data_schema=dict(const={}),result_schema=schema,example=dict(params={},data={},result={'tag':tag}))])
d.handler('ping',contract)(lambda msg:{'tag':tag})
d.handler(tag,contract)(lambda msg:{'tag':tag})
@d.handler('hold',contract)
async def hold(msg):
 await permit.wait()
 return {'tag':tag}
class Handler(socketserver.StreamRequestHandler):
 def handle(self):
  while (request:=self.rfile.readline()):
   if request==b'close\n':
    self.wfile.write(b'closed\n')
    self.wfile.flush()
    return
   if request==b'release\n':
    event_loop.call_soon_threadsafe(permit.set)
    self.wfile.write(b'released\n')
    self.wfile.flush()
    continue
   self.wfile.write((tag+'\n').encode())
   self.wfile.flush()
async def ready():
 global event_loop
 event_loop=asyncio.get_running_loop()
 if tag=='slow': await asyncio.sleep(30)
 if tag=='bad_ready': raise RuntimeError('rejected fixture startup')
 if tag=='bound': await d.storage_insert('row', 'fixture', {'value': 1})
 for endpoint in d.bindings.values():
  server=socketserver.ThreadingTCPServer((endpoint['host'],endpoint['port']),Handler)
  server.daemon_threads=True
  binding.append(server)
  threading.Thread(target=server.serve_forever,daemon=True).start()
associations=[dict(group_id='cutover',record_id='row',path='/value')] if tag=='bound' else None
asyncio.run(d.run_async(on_start=ready,storage_associations=associations))
"#;

fn specs(name: &str, tag: &str, ports: &[SocketAddr]) -> DomainProcessSpec {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    let ports: Vec<_> = ports
        .iter()
        .enumerate()
        .map(|(i, address)| json!({"name": format!("port{i}"), "listen": address}))
        .collect();
    serde_json::from_value(json!({
        "domain_id":name,
        "command":if cfg!(windows) {"python"} else {"python3"},
        "args":["-c", SDK, name, tag],
        "env":{"PYTHONPATH":root.join("tests/ffi/python")},
        "auto_restart":false,
        "ports":ports,
    }))
    .unwrap()
}

fn wait_for_assembly_route(kernel: &AtelierKernel, tag: &str) {
    let target = format!("service.{tag}");
    let deadline = Instant::now() + Duration::from_secs(12);
    while !kernel.router().active_routes().contains(&target) {
        assert!(Instant::now() < deadline, "missing restored route {target}");
        thread::sleep(Duration::from_millis(15));
    }
}

#[test]
fn issue72_crash_restores_only_the_durable_decision() {
    struct Host(Child);
    impl Drop for Host {
        fn drop(&mut self) {
            let _ = self.0.kill();
            let _ = self.0.wait();
        }
    }

    for (phase, expected) in [("before", "old"), ("after", "new")] {
        let root = tempfile::tempdir().unwrap();
        let mut host = Host(Command::new(std::env::current_exe().unwrap())
            .args(["--exact", "supervisor::transaction_cutover::issue72_crash_fixture", "--nocapture"])
            .env("ATELIER_TEST_ASSEMBLY_ROOT", root.path())
            .env("ATELIER_TEST_ASSEMBLY_CRASH", phase)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .spawn().unwrap());
        let deadline = Instant::now() + Duration::from_secs(20);
        while !root.path().join("at_crash_boundary").exists() {
            assert!(Instant::now() < deadline && host.0.try_wait().unwrap().is_none(), "fixture did not reach {phase}");
            thread::sleep(Duration::from_millis(15));
        }
        host.0.kill().unwrap();
        assert!(!host.0.wait().unwrap().success());

        let kernel = AtelierKernel::open_with_db(root.path().join("kernel.db")).unwrap();
        wait_for_assembly_route(&kernel, expected);
        let reader = kernel.attach_domain("reader");
        assert_eq!(query(&reader, "service.ping", "Ping", json!({}))["tag"], expected);
    }
}

#[test]
fn issue72_crash_fixture() {
    let Some(root) = std::env::var_os("ATELIER_TEST_ASSEMBLY_ROOT") else { return };
    let root = std::path::PathBuf::from(root);
    let kernel = AtelierKernel::open_with_db(root.join("kernel.db")).unwrap();
    let supervisor = kernel.supervisor();
    supervisor.spawn_process_domain(specs("service", "old", &[])).unwrap();
    wait_for_assembly_route(&kernel, "old");
    let barrier = Box::new(move |_: &mut ManagedProcess| {
        std::fs::write(root.join("at_crash_boundary"), "").unwrap();
        let (_hold, wait) = mpsc::channel::<()>();
        let _ = wait.recv();
    });
    let mut fixture = CutoverFixture::default();
    match std::env::var("ATELIER_TEST_ASSEMBLY_CRASH").as_deref() {
        Ok("before") => fixture.before_assembly_commit = Some(barrier),
        Ok("after") => fixture.after_durable_decision = Some(barrier),
        phase => panic!("unexpected crash fixture phase {phase:?}"),
    }
    *supervisor.inner.cutover_fixture.lock() = Some(fixture);
    supervisor.update_process_domain(
        "service", Some(specs("service", "new", &[])), None, Duration::from_secs(5),
    ).unwrap();
}

#[test]
fn issue72_uncertain_commit_and_unpublished_commit_stop_only_the_affected_domain() {
    for lose_result in [true, false] {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("kernel.db");
        let kernel = AtelierKernel::open_with_db(&path).unwrap();
        let supervisor = kernel.supervisor();
        supervisor.spawn_process_domain(specs("service", "old", &[])).unwrap();
        wait_for_assembly_route(&kernel, "old");
        let reader = kernel.attach_domain("reader");
        let healthy = kernel.attach_domain("healthy");
        crate::receipt_fixture::registered(&healthy, &healthy.register_handlers(&[crate::handler_fixture::handler("run", &["Ping"])]));

        if lose_result {
            supervisor.inner.assembly.as_ref().unwrap().lose_next_commit_result();
        } else {
            *supervisor.inner.cutover_fixture.lock() = Some(CutoverFixture {
                reject_publication: true,
                ..Default::default()
            });
        }
        let error = supervisor.update_process_domain(
            "service", Some(specs("service", "new", &[])), None, Duration::from_secs(5),
        ).unwrap_err();
        assert_eq!(error.assembly_code(), Some(if lose_result {
            "assembly_outcome_unknown"
        } else {
            "assembly_committed_runtime_failed"
        }));
        assert_eq!(kernel.router().active_routes(), vec!["healthy.run"]);
        assert_eq!(supervisor.respawn_domain("service").unwrap_err().assembly_code(), Some("assembly_outcome_unknown"));
        assert!(matches!(
            supervisor.detach_process_domain_result(
                "service",
                &ProcessDiagnostics::operation(kernel.logger(), "detach", Some("service"))
            ),
            DetachOutcome::AssemblyOutcomeUnknown
        ));
        drop(reader);
        drop(healthy);
        drop(kernel);
        let recovered = AtelierKernel::open_with_db(&path).unwrap();
        wait_for_assembly_route(&recovered, "new");
    }
}

fn allocate_ports() -> [SocketAddr; 2] {
    let first = TcpListener::bind("127.0.0.1:0").unwrap();
    let second = TcpListener::bind("127.0.0.1:0").unwrap();
    [first.local_addr().unwrap(), second.local_addr().unwrap()]
}

#[cfg(target_os = "linux")]
const CRASH_PHASE: &str = "ATELIER_TEST_TX06_CRASH_PHASE";
#[cfg(target_os = "linux")]
const RELAY_READY: &str = "tx06-publisher-fixture ";

#[cfg(target_os = "linux")]
#[test]
fn tx06_publisher_exit_releases_product_relays() {
    use std::os::unix::process::ExitStatusExt;

    struct Host(Child);
    impl Drop for Host {
        fn drop(&mut self) {
            let _ = self.0.kill();
            let _ = self.0.wait();
        }
    }

    let _serial = CUTOVER_TEST.lock();
    for (phase, expected) in [("prepared", "old"), ("committed", "new"), ("normal", "new")] {
        let mut host = Host(
            Command::new(std::env::current_exe().unwrap())
                .args([
                    "--exact",
                    "supervisor::transaction_cutover::tx06_publisher_fixture",
                    "--nocapture",
                ])
                .env(CRASH_PHASE, phase)
                .stdin(Stdio::piped())
                .stdout(Stdio::piped())
                .spawn()
                .unwrap(),
        );
        let output = host.0.stdout.take().unwrap();
        let (announce, ready) = mpsc::channel();
        thread::spawn(move || {
            for line in BufReader::new(output).lines().map_while(Result::ok) {
                if let Some(ports) = line.strip_prefix(RELAY_READY) {
                    let _ = announce.send(serde_json::from_str::<[SocketAddr; 2]>(ports).unwrap());
                }
            }
        });
        let ports = ready.recv_timeout(Duration::from_secs(20)).unwrap();
        for port in ports {
            finish_connection(connect_tag(port, expected));
        }
        if phase == "normal" {
            drop(host.0.stdin.take());
        } else {
            host.0.kill().unwrap();
        }
        let deadline = Instant::now() + Duration::from_secs(8);
        loop {
            if let Some(status) = host.0.try_wait().unwrap() {
                if phase == "normal" {
                    assert!(status.success());
                } else {
                    assert_eq!(status.signal(), Some(libc::SIGKILL));
                }
                break;
            }
            assert!(Instant::now() < deadline, "{phase} publisher stayed alive");
            thread::sleep(Duration::from_millis(10));
        }
        for port in ports {
            let deadline = Instant::now() + Duration::from_secs(5);
            loop {
                if TcpStream::connect_timeout(&port, Duration::from_millis(200))
                    .is_err_and(|error| error.kind() == std::io::ErrorKind::ConnectionRefused)
                {
                    break;
                }
                assert!(Instant::now() < deadline, "{phase} relay still owns {port}");
                thread::sleep(Duration::from_millis(10));
            }
        }
    }
}

#[cfg(target_os = "linux")]
#[test]
fn tx06_publisher_fixture() {
    let Ok(phase) = std::env::var(CRASH_PHASE) else {
        return;
    };
    let kernel = AtelierKernel::new_in_memory().unwrap();
    let supervisor = kernel.supervisor();
    let ports = allocate_ports();
    supervisor
        .spawn_process_domain(specs("service", "old", &ports))
        .unwrap();
    for port in ports {
        finish_connection(connect_tag(port, "old"));
    }
    let hold = move || {
        println!("{RELAY_READY}{}", serde_json::to_string(&ports).unwrap());
        std::io::stdout().flush().unwrap();
        assert_eq!(std::io::stdin().read_line(&mut String::new()).unwrap(), 0);
    };
    if phase == "prepared" {
        *supervisor.inner.cutover_fixture.lock() = Some(CutoverFixture {
            before_publish: Some(Box::new(move |_| hold())),
            ..Default::default()
        });
    }
    supervisor
        .update_process_domain(
            "service",
            Some(specs("service", "new", &ports)),
            None,
            Duration::from_secs(5),
        )
        .unwrap();
    if phase != "prepared" {
        hold();
    }
}

fn tcp_read(stream: &mut TcpStream) -> std::io::Result<String> {
    stream.write_all(b"ping\n")?;
    let mut reply = String::new();
    BufReader::new(stream).read_line(&mut reply)?;
    Ok(reply.trim().to_owned())
}

fn finish_connection(mut stream: TcpStream) {
    stream.write_all(b"close\n").unwrap();
    let mut reply = String::new();
    BufReader::new(&mut stream).read_line(&mut reply).unwrap();
    assert_eq!(reply.trim(), "closed");
    let _ = stream.shutdown(Shutdown::Both);
}

fn connect_tag(port: SocketAddr, tag: &str) -> TcpStream {
    let deadline = Instant::now() + Duration::from_secs(8);
    loop {
        if let Ok(mut stream) = TcpStream::connect_timeout(&port, Duration::from_millis(200)) {
            stream
                .set_read_timeout(Some(Duration::from_millis(600)))
                .unwrap();
            if let Ok(reply) = tcp_read(&mut stream) {
                if !reply.is_empty() {
                    assert_eq!(reply, tag, "{port} returned the wrong published generation");
                    return stream;
                }
            }
        }
        assert!(Instant::now() < deadline, "{port} never returned {tag}");
        thread::sleep(Duration::from_millis(15));
    }
}

fn query(client: &DomainPipeClient, target: &str, message_type: &str, params: Value) -> Value {
    let id = client.send_one(vec![target.to_owned()], message_type, params, json!({}));
    wait_receipt(client, &id, ContractStatus::Completed).unwrap()
}

fn wait_receipt(client: &DomainPipeClient, id: &str, status: ContractStatus) -> Option<Value> {
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        for frame in client.drain_frames() {
            if let KernelToDomainFrame::Receipt(r) = frame {
                if r.message_id == id && r.status == status {
                    return r.data;
                }
            }
        }
        assert!(Instant::now() < deadline, "{id} did not reach {status:?}");
        thread::sleep(Duration::from_millis(10));
    }
}

fn view(reader: &DomainPipeClient, tag: &str) -> Value {
    let data = query(
        reader,
        "kernel.runtime",
        "QueryDomainAssembly",
        json!({"domain":"service"}),
    );
    let row = &data["domain"];
    assert_eq!(row["handlers"]["ping"], tag);
    assert_eq!(row["process"]["args"][3], tag);
    assert_eq!(
        row["process"]["active_managed_ports"]
            .as_array()
            .unwrap()
            .len(),
        2
    );
    row.clone()
}

fn assert_live(reader: &DomainPipeClient, ports: &[SocketAddr], tag: &str) -> Value {
    for port in ports {
        finish_connection(connect_tag(*port, tag));
    }
    let snapshot = view(reader, tag);
    assert_eq!(query(reader, "service.ping", "Ping", json!({}))["tag"], tag);
    snapshot
}

fn assert_control(name: &str, tag: &str) -> u32 {
    let reply =
        crate::frontend::control::client::request(name, Some("fixture"), json!({"op":"snapshot"}))
            .unwrap();
    let body = &reply["data"];
    let service = body["domains"]
        .as_array()
        .unwrap()
        .iter()
        .find(|entry| entry["domain_id"] == "service")
        .unwrap();
    let mut registered = vec![
        format!("service.{tag}"),
        "service.ping".to_owned(),
        "service.hold".to_owned(),
    ];
    registered.sort_unstable();
    assert_eq!(service["routes"], json!(registered));
    let published: Vec<_> = body["routes"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(Value::as_str)
        .filter(|route| route.starts_with("service."))
        .collect();
    assert_eq!(published, registered);
    service["pid"].as_u64().unwrap() as u32
}

#[test]
fn tx06_fault_matrix_restores_only_the_published_generation() {
    let _serial = CUTOVER_TEST.lock();
    let kernel = AtelierKernel::new_in_memory().unwrap();
    let supervisor = kernel.supervisor();
    let reader = kernel.attach_domain("reader");
    let ports = allocate_ports();
    supervisor
        .spawn_process_domain(specs("service", "old", &ports))
        .unwrap();
    let old = assert_live(&reader, &ports, "old");

    let mut nonexistent = specs("service", "unused", &ports);
    nonexistent.command = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/absent-tx06-domain")
        .to_string_lossy()
        .into_owned();
    assert!(
        supervisor
            .update_process_domain("service", Some(nonexistent), None, Duration::from_secs(2))
            .is_err()
    );
    for tag in ["bad_contract", "bad_ready", "slow"] {
        let timeout = if tag == "slow" {
            Duration::from_millis(350)
        } else {
            Duration::from_secs(3)
        };
        assert!(
            supervisor
                .update_process_domain(
                    "service",
                    Some(specs("service", tag, &ports)),
                    None,
                    timeout
                )
                .is_err()
        );
        assert_eq!(assert_live(&reader, &ports, "old"), old);
    }
    for (fixture, reason) in [
        (
            CutoverFixture {
                reject_session: true,
                ..Default::default()
            },
            "session preparation rejected",
        ),
        (
            CutoverFixture {
                terminate_relay: Some(ports[0]),
                ..Default::default()
            },
            "ingress prepare failed",
        ),
        (
            CutoverFixture {
                terminate_relay: Some(ports[1]),
                ..Default::default()
            },
            "ingress prepare failed",
        ),
        (
            CutoverFixture {
                at_publish: Some(Box::new(|candidate| {
                    let child = candidate.child.as_mut().unwrap();
                    child.kill().unwrap();
                    child.wait().unwrap();
                })),
                ..Default::default()
            },
            "candidate lost readiness before commit",
        ),
    ] {
        *supervisor.inner.cutover_fixture.lock() = Some(fixture);
        let error = supervisor
            .update_process_domain(
                "service",
                Some(specs("service", "not_visible", &ports)),
                None,
                Duration::from_secs(5),
            )
            .unwrap_err();
        assert!(error.to_string().contains(reason), "{error}");
        assert_eq!(assert_live(&reader, &ports, "old"), old);
    }
    let mut held = connect_tag(ports[1], "old");
    let inflight = kernel.attach_domain("inflight");
    let pending = inflight.send_one(
        vec!["service.hold".to_owned()],
        "Ping",
        json!({}),
        json!({}),
    );
    wait_receipt(&inflight, &pending, ContractStatus::Started);
    // Acknowledged Prepare is complete. Losing one relay's control channel here
    // must not trigger a second RPC or undo the publication on the healthy relay.
    *supervisor.inner.cutover_fixture.lock() = Some(CutoverFixture {
        at_publish: Some(Box::new(move |candidate| {
            candidate
                .bindings
                .iter()
                .find(|(relay, _)| relay.listen_address() == ports[0])
                .unwrap()
                .0
                .terminate_for_test();
        })),
        ..Default::default()
    });
    let committed = supervisor
        .update_process_domain(
            "service",
            Some(specs("service", "new", &ports)),
            None,
            Duration::from_secs(5),
        )
        .unwrap();
    let new = assert_live(&reader, &ports, "new");
    assert_eq!(new["instance_id"], committed.instance_id);
    assert_eq!(new["process"]["pid"], committed.new_pid);
    assert_eq!(tcp_read(&mut held).unwrap(), "old");

    let control = supervisor.inner.control("service").unwrap();
    let relay = control.state.lock().forwarders["port0"].1.clone();
    relay.terminate_for_test();
    assert_eq!(assert_live(&reader, &ports, "new"), new);
    assert_eq!(tcp_read(&mut held).unwrap(), "old");
    held.write_all(b"release\n").unwrap();
    let mut result = String::new();
    BufReader::new(&mut held).read_line(&mut result).unwrap();
    assert_eq!(result.trim(), "released");
    assert_eq!(
        wait_receipt(&inflight, &pending, ContractStatus::Completed).unwrap()["tag"],
        "old"
    );
    finish_connection(held);
    let old_instance = old["instance_id"].as_u64().unwrap();
    let deadline = Instant::now() + Duration::from_secs(6);
    while kernel
        .router()
        .is_valid_instance_for_domain("service", old_instance)
    {
        assert!(Instant::now() < deadline, "old route never drained");
        thread::sleep(Duration::from_millis(20));
    }
}

#[test]
fn tx06_prepared_ingress_does_not_serialize_other_domain_operations() {
    let _serial = CUTOVER_TEST.lock();
    let kernel = Arc::new(AtelierKernel::new_in_memory().unwrap());
    let supervisor = kernel.supervisor();
    let reader = kernel.attach_domain("reader");
    let ports = allocate_ports();
    supervisor
        .spawn_process_domain(specs("service", "old", &ports))
        .unwrap();
    supervisor
        .spawn_process_domain(specs("independent", "independent_old", &[]))
        .unwrap();
    let old = assert_live(&reader, &ports, "old");
    let mut held = connect_tag(ports[0], "old");
    let name = format!("tx06-{}", uuid::Uuid::new_v4().simple());
    let _channel = crate::frontend::control::spawn(&kernel, &name, Some("fixture".into())).unwrap();
    let (prepared, wait_prepared) = mpsc::channel();
    let (resume, wait_resume) = mpsc::channel();
    *supervisor.inner.cutover_fixture.lock() = Some(CutoverFixture {
        before_publish: Some(Box::new(move |_| {
            prepared.send(()).unwrap();
            wait_resume.recv_timeout(Duration::from_secs(10)).unwrap();
        })),
        ..Default::default()
    });
    thread::scope(|scope| {
        let first = scope.spawn(|| {
            supervisor
                .update_process_domain(
                    "service",
                    Some(specs("service", "new", &ports)),
                    None,
                    Duration::from_secs(5),
                )
                .unwrap()
        });
        wait_prepared.recv_timeout(Duration::from_secs(8)).unwrap();
        assert_eq!(assert_live(&reader, &ports, "old"), old);
        assert_eq!(
            u64::from(assert_control(&name, "old")),
            old["process"]["pid"].as_u64().unwrap()
        );
        assert!(
            supervisor
                .inner
                .control("service")
                .unwrap()
                .operation
                .try_lock()
                .is_none()
        );
        let new_independent = supervisor
            .update_process_domain(
                "independent",
                Some(specs("independent", "independent_new", &[])),
                None,
                Duration::from_secs(5),
            )
            .unwrap();
        assert_eq!(
            query(&reader, "independent.ping", "Ping", json!({}))["tag"],
            "independent_new"
        );
        assert_eq!(
            supervisor.get_pid("independent"),
            Some(new_independent.new_pid)
        );
        assert!(
            !supervisor
                .inner
                .control("independent")
                .unwrap()
                .operation
                .lock()
                .as_ref()
                .unwrap()
                .is_shared()
        );
        assert_eq!(assert_live(&reader, &ports, "old"), old);
        resume.send(()).unwrap();
        let committed = first.join().unwrap();
        assert_eq!(
            assert_live(&reader, &ports, "new")["instance_id"],
            committed.instance_id
        );
        assert_eq!(tcp_read(&mut held).unwrap(), "old");
        assert_eq!(assert_control(&name, "new"), committed.new_pid);
    });
    finish_connection(held);
}

#[test]
fn tx06_final_publish_does_not_wait_for_sqlite_or_observer_history() {
    let _serial = CUTOVER_TEST.lock();
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("cutover.sqlite3");
    let kernel = Arc::new(AtelierKernel::open_with_db_and_root(&path, dir.path()).unwrap());
    let supervisor = kernel.supervisor();
    let reader = kernel.attach_domain("reader");
    let ports = allocate_ports();
    supervisor
        .spawn_process_domain(specs("service", "bound", &ports))
        .unwrap();
    let old = assert_live(&reader, &ports, "bound");
    let name = format!("tx06-{}", uuid::Uuid::new_v4().simple());
    let _channel = crate::frontend::control::spawn(&kernel, &name, Some("fixture".into())).unwrap();
    let db = rusqlite::Connection::open(crate::receipt_fixture::business_path(&path)).unwrap();
    db.busy_timeout(Duration::from_secs(3)).unwrap();
    let protected = || -> i64 {
        db.query_row(
            "SELECT count(*) FROM storage_association_members WHERE group_id='cutover' AND domain='service'",
            [], |row| row.get(0),
        ).unwrap()
    };
    let deadline = Instant::now() + Duration::from_secs(5);
    while protected() == 0 {
        assert!(
            Instant::now() < deadline,
            "old declaration was never confirmed"
        );
        thread::sleep(Duration::from_millis(10));
    }

    let (ready, wait_ready) = mpsc::channel();
    let (resume, wait_resume) = mpsc::channel();
    let (installed, wait_installed) = mpsc::channel();
    *supervisor.inner.cutover_fixture.lock() = Some(CutoverFixture {
        after_durable_decision: Some(Box::new(move |candidate| {
            ready.send(candidate.pid).unwrap();
            wait_resume.recv_timeout(Duration::from_secs(8)).unwrap();
        })),
        before_observation: Some(Box::new(move || installed.send(()).unwrap())),
        ..Default::default()
    });
    let committed = thread::scope(|scope| {
        let update = scope.spawn(|| {
            supervisor
                .update_process_domain(
                    "service",
                    Some(specs("service", "new", &ports)),
                    None,
                    Duration::from_secs(5),
                )
                .unwrap()
        });
        let candidate = wait_ready.recv_timeout(Duration::from_secs(8)).unwrap();
        for port in ports {
            finish_connection(connect_tag(port, "bound"));
        }
        db.execute_batch("BEGIN IMMEDIATE").unwrap();
        kernel.observer().with_history_locked(|| {
            resume.send(()).unwrap();
            wait_installed.recv_timeout(Duration::from_secs(3)).unwrap();
            for port in ports {
                finish_connection(connect_tag(port, "new"));
            }
            let (report, snapshot) = mpsc::channel();
            let name = &name;
            scope.spawn(move || report.send(assert_control(name, "new")).unwrap());
            assert_eq!(
                snapshot.recv_timeout(Duration::from_secs(3)).unwrap(),
                candidate
            );
            assert_eq!(protected(), 1);
            assert!(!update.is_finished());
        });
        update.join().unwrap()
    });
    assert_ne!(
        committed.new_pid,
        old["process"]["pid"].as_u64().unwrap() as u32
    );
    assert!(
        committed
            .association_warnings
            .iter()
            .any(|warning| warning.group_id.as_deref() == Some("cutover")
                && warning.reason == "association_declaration_failed")
    );
    assert_eq!(protected(), 1);
    db.execute_batch("ROLLBACK").unwrap();
    assert_eq!(
        assert_live(&reader, &ports, "new")["instance_id"],
        committed.instance_id
    );
    let recovered = supervisor
        .update_process_domain(
            "service",
            Some(specs("service", "recovered", &ports)),
            None,
            Duration::from_secs(5),
        )
        .unwrap();
    assert!(
        recovered
            .association_warnings
            .iter()
            .any(|warning| warning.group_id.as_deref() == Some("cutover")
                && warning.reason == "association_omitted_at_startup")
    );
    assert_eq!(protected(), 0);
    assert_live(&reader, &ports, "recovered");
}

#[test]
fn tx06_delayed_observation_cannot_overwrite_a_committed_process_exit() {
    let _serial = CUTOVER_TEST.lock();
    let kernel = AtelierKernel::new_in_memory().unwrap();
    let supervisor = kernel.supervisor();
    let reader = kernel.attach_domain("reader");
    let ports = allocate_ports();
    supervisor
        .spawn_process_domain(specs("service", "old", &ports))
        .unwrap();
    let old = assert_live(&reader, &ports, "old");
    let observed = || {
        let state = kernel.observer().domain_state_snapshot().details.unwrap();
        state["domains"]
            .as_array()
            .unwrap()
            .iter()
            .find(|row| row["domain_id"] == "service")
            .unwrap()
            .clone()
    };
    let (installed, wait_installed) = mpsc::channel();
    let (resume, wait_resume) = mpsc::channel();
    *supervisor.inner.cutover_fixture.lock() = Some(CutoverFixture {
        before_observation: Some(Box::new(move || {
            installed.send(()).unwrap();
            wait_resume.recv_timeout(Duration::from_secs(10)).unwrap();
        })),
        ..Default::default()
    });
    thread::scope(|scope| {
        let update = scope.spawn(|| {
            supervisor
                .update_process_domain(
                    "service",
                    Some(specs("service", "new", &ports)),
                    None,
                    Duration::from_secs(5),
                )
                .unwrap()
        });
        wait_installed.recv_timeout(Duration::from_secs(8)).unwrap();
        assert_eq!(observed()["instance_id"], old["instance_id"]);
        let new = assert_live(&reader, &ports, "new");
        let control = supervisor.inner.control("service").unwrap();
        {
            let mut state = control.state.lock();
            let child = state.process.as_mut().unwrap().child.as_mut().unwrap();
            child.kill().unwrap();
            child.wait().unwrap();
        }
        let deadline = Instant::now() + Duration::from_secs(5);
        let fault = loop {
            let state = observed();
            if state["status"] == "faulted" {
                break state;
            }
            assert!(
                Instant::now() < deadline,
                "new process exit did not reach the observer"
            );
            thread::sleep(Duration::from_millis(10));
        };
        assert_eq!(fault["instance_id"], new["instance_id"]);
        resume.send(()).unwrap();
        assert_eq!(
            update.join().unwrap().instance_id,
            new["instance_id"].as_u64().unwrap()
        );
        assert_eq!(observed(), fault);
    });
}
