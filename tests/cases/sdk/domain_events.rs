//! Public event subscription through the three SDK processes and actual TCP relays.
use atelier_kernel::{
    AtelierKernel, ContractStatus, DomainPipeClient, DomainProcessSpec, DomainStatus,
    KERNEL_EVENTS_TARGET, KernelMessage, KernelToDomainFrame, MSG_SUBSCRIBE_DOMAIN_EVENTS,
    MSG_SYSTEM_DOMAIN_EVENT, MSG_UNSUBSCRIBE_DOMAIN_EVENTS,
};
use serde_json::{Value, json};
use std::fs;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{Shutdown, SocketAddr, TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::sync::Barrier;
use std::time::{Duration, Instant};

const WAIT: Duration = Duration::from_secs(12);

struct Client {
    pipe: DomainPipeClient,
    events: Vec<KernelMessage>,
}

impl Client {
    fn next(&mut self, deadline: Instant) -> KernelToDomainFrame {
        let timeout = deadline.saturating_duration_since(Instant::now());
        self.pipe
            .recv_frame_timeout(timeout)
            .expect("expected an IPC frame")
    }

    fn request(&mut self, target: &str, kind: &str, params: Value, data: Value) -> Value {
        let id = self
            .pipe
            .send_one(vec![target.to_owned()], kind, params, data);
        let deadline = Instant::now() + WAIT;
        loop {
            match self.next(deadline) {
                KernelToDomainFrame::Receipt(r) if r.message_id == id && r.status.is_terminal() => {
                    assert_eq!(r.status, ContractStatus::Completed, "{r:?}");
                    return r.data.unwrap();
                }
                KernelToDomainFrame::Deliver(message) => self.events.push(message),
                _ => {}
            }
        }
    }

    fn next_domain_event(&mut self) -> Value {
        let deadline = Instant::now() + WAIT;
        loop {
            if let Some(index) = self
                .events
                .iter()
                .position(|m| m.target == KERNEL_EVENTS_TARGET)
            {
                let message = self.events.remove(index);
                assert_eq!(message.message_type, MSG_SYSTEM_DOMAIN_EVENT);
                assert_eq!(message.source_domain, "kernel");
                assert_eq!(message.data["event_id"], message.message_id);
                assert_eq!(
                    message.data["recipient"],
                    json!({
                        "domain_id": self.pipe.domain_id(), "instance_id": self.pipe.instance_id(),
                    })
                );
                return message.data;
            }
            if let KernelToDomainFrame::Deliver(message) = self.next(deadline) {
                self.events.push(message);
            }
        }
    }
}

fn wait<T>(description: &str, mut condition: impl FnMut() -> Option<T>) -> T {
    let deadline = Instant::now() + WAIT;
    loop {
        if let Some(value) = condition() {
            return value;
        }
        assert!(Instant::now() < deadline, "timed out: {description}");
        std::thread::sleep(Duration::from_millis(10));
    }
}

struct ProcessFixture {
    prefix: PathBuf,
    spec: DomainProcessSpec,
}

impl ProcessFixture {
    fn path(&self, suffix: &str) -> PathBuf {
        self.prefix.with_extension(suffix)
    }

    fn signal(&self, suffix: &str) {
        fs::write(self.path(suffix), "").unwrap();
    }

    fn ready(&self) -> Value {
        let ids: Vec<Value> = wait("child subscribed twice", || {
            serde_json::from_str(&fs::read_to_string(self.path("ready")).ok()?).ok()
        });
        assert_eq!(ids[0], ids[1], "{ids:?}");
        assert_eq!(ids[0]["status"], "subscribed");
        assert!(ids[0]["subscription_id"].is_string());
        ids[0]["subscription_id"].clone()
    }

    fn entries(&self, suffix: &str) -> Vec<Value> {
        fs::read_to_string(self.path(suffix))
            .unwrap_or_default()
            .split_inclusive('\n')
            .filter(|line| line.ends_with('\n'))
            .map(|line| serde_json::from_str(line).unwrap())
            .collect()
    }

    fn events(&self, count: usize, subscription: &Value) -> Vec<Value> {
        wait("receive expected frames", || {
            let records: Vec<_> = self
                .entries("events")
                .into_iter()
                .filter(|record| record["subscription_id"] == *subscription)
                .collect();
            (records.len() >= count).then_some(records)
        })
    }
}

fn fixture(root: &Path, lang: &str, mode: &str, ports: [SocketAddr; 2]) -> ProcessFixture {
    let source = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let sdk = source.join("tests/ffi");
    let prefix = root.join(mode);
    let mut args = Vec::new();
    let command = match lang {
        "python" => {
            let script = root.join("domain_events.py");
            fs::write(&script, include_str!("fixtures/domain_events.py")).unwrap();
            args.push(script.to_string_lossy().into_owned());
            if cfg!(windows) { "python" } else { "python3" }.to_owned()
        }
        "node" => {
            let script = root.join("domain_events.cjs");
            fs::write(&script, include_str!("fixtures/domain_events.cjs")).unwrap();
            args.push(script.to_string_lossy().into_owned());
            args.push(sdk.join("nodejs").to_string_lossy().into_owned());
            "node".to_owned()
        }
        "rust" => {
            args.push("--domain-events-fixture".into());
            let filename = if cfg!(windows) {
                "domain.exe"
            } else {
                "domain"
            };
            let executable = sdk.join("../../target/debug/examples").join(filename);
            assert!(executable.is_file(), "build SDK example at {executable:?}");
            executable.to_string_lossy().into_owned()
        }
        _ => unreachable!(),
    };
    args.extend([
        prefix.to_string_lossy().into_owned(),
        "binding_owner".into(),
        mode.into(),
    ]);
    let spec = serde_json::from_value(json!({
        "domain_id": "binding_owner",
        "command": command,
        "args": args,
        "env": {"PYTHONPATH":sdk.join("python")},
        "auto_restart": false,
        "ports": [
            {"name":"first","listen":ports[0]},
            {"name":"second","listen":ports[1]},
        ],
    }))
    .unwrap();
    ProcessFixture { prefix, spec }
}

fn ping(stream: &mut TcpStream) -> String {
    stream.write_all(b"ping\n").unwrap();
    let mut line = String::new();
    BufReader::new(stream).read_line(&mut line).unwrap();
    line.trim().into()
}

fn assert_port_events(events: &[Value], kinds: [&str; 3], ports: [SocketAddr; 2], generation: u64) {
    assert_eq!(events.len(), 3, "{events:?}");
    let mut port_index = 0;
    for (i, (event, kind)) in events.iter().zip(kinds).enumerate() {
        assert_eq!(event["sequence"], i + 1);
        assert_eq!(event["kind"], kind);
        assert_eq!(
            event["recipient"],
            json!({"domain_id":"binding_owner","instance_id":generation})
        );
        if kind == "snapshot_complete" {
            continue;
        }
        let name = ["first", "second"][port_index];
        assert_eq!(
            event["object"],
            json!({
                "type":"port_binding", "id":{"domain_id":"binding_owner","name":name},
            })
        );
        assert_eq!(event["state"]["name"], name);
        assert_eq!(
            event["state"]["service_listen"],
            ports[port_index].to_string()
        );
        assert_eq!(event["state"]["instance_id"], generation);
        assert_ne!(
            event["state"]["service_listen"],
            event["state"]["internal_bind"]
        );
        let internal: SocketAddr = event["state"]["internal_bind"]
            .as_str()
            .unwrap()
            .parse()
            .unwrap();
        assert!(internal.ip().is_loopback());
        if kind == "change" {
            assert_eq!(event["event_type"], "PortBindingChanged");
            assert_eq!(event["cause"], "backend_activated");
        }
        port_index += 1;
    }
}

#[test]
#[ignore = "requires the Rust SDK example and real Python and Node runtimes"]
fn domain_events_reach_the_owning_generation_in_all_sdks() {
    for lang in ["python", "node", "rust"] {
        println!("checking {lang}");
        exercise(lang);
    }
}

fn exercise(lang: &str) {
    let first_socket = TcpListener::bind("127.0.0.1:0").unwrap();
    let second_socket = TcpListener::bind("127.0.0.1:0").unwrap();
    let ports = [
        first_socket.local_addr().unwrap(),
        second_socket.local_addr().unwrap(),
    ];
    drop((first_socket, second_socket));
    let root = tempfile::tempdir().unwrap();
    let kernel = AtelierKernel::new_in_memory().unwrap();
    let supervisor = kernel.supervisor();
    let mut control = Client {
        pipe: kernel.attach_domain("spectator"),
        events: Vec::new(),
    };
    let mut observer = Client {
        pipe: kernel.attach_domain("observer"),
        events: Vec::new(),
    };
    observer.request("kernel.observer", "SubscribeObserver", json!({}), json!({}));
    let unrelated = control.request(
        KERNEL_EVENTS_TARGET,
        MSG_SUBSCRIBE_DOMAIN_EVENTS,
        json!({}),
        json!({}),
    );
    let empty = control.next_domain_event();
    assert_eq!(empty["kind"], "snapshot_complete");
    assert_eq!(empty["subscription_id"], unrelated["subscription_id"]);

    let start = fixture(root.path(), lang, "initial", ports);
    supervisor.spawn_process_domain(start.spec.clone()).unwrap();
    let initial_id = start.ready();
    let initial_generation = kernel.router().domain_instance_id("binding_owner").unwrap();
    assert_eq!(start.events(1, &initial_id)[0]["kind"], "snapshot_complete");
    start.signal("go");
    let initial_events = start.events(3, &initial_id);
    assert_port_events(
        &initial_events,
        ["snapshot_complete", "change", "change"],
        ports,
        initial_generation,
    );
    wait(
        "both changes finish while the snapshot callback is blocked",
        || {
            let done = start.entries("done");
            (done.contains(&json!(2)) && done.contains(&json!(3))).then_some(())
        },
    );
    assert!(!start.entries("done").contains(&json!(1)));
    start.signal("release");
    wait("snapshot callback completes", || {
        start.entries("done").contains(&json!(1)).then_some(())
    });

    let mut held = TcpStream::connect(ports[0]).unwrap();
    held.set_read_timeout(Some(WAIT)).unwrap();
    assert_eq!(ping(&mut held), "initial");
    assert_eq!(
        control.request(
            "binding_owner.fixture",
            "Fixture",
            json!({}),
            json!({"op":"ping"})
        )["mode"],
        "initial"
    );

    let rejected = fixture(root.path(), lang, "reject", ports);
    std::thread::scope(|scope| {
        let update = scope.spawn(|| {
            supervisor.update_process_domain(
                "binding_owner",
                Some(rejected.spec.clone()),
                None,
                WAIT,
            )
        });
        rejected.ready();
        assert!(rejected.entries("events").is_empty());
        assert_eq!(ping(&mut held), "initial");
        rejected.signal("go");
        assert!(
            update
                .join()
                .unwrap()
                .unwrap_err()
                .to_string()
                .contains("fixture rejected readiness")
        );
    });
    assert!(rejected.entries("events").is_empty());
    assert_eq!(
        kernel.router().domain_instance_id("binding_owner"),
        Some(initial_generation)
    );

    let replacement = fixture(root.path(), lang, "replacement", ports);
    let (generation, replacement_id) = std::thread::scope(|scope| {
        let update = scope.spawn(|| {
            supervisor.update_process_domain(
                "binding_owner",
                Some(replacement.spec.clone()),
                None,
                WAIT,
            )
        });
        let id = replacement.ready();
        assert!(replacement.entries("events").is_empty());
        assert_eq!(ping(&mut held), "initial");
        replacement.signal("go");
        (update.join().unwrap().unwrap().instance_id, id)
    });
    let replacement_events = replacement.events(3, &replacement_id);
    assert_port_events(
        &replacement_events,
        ["snapshot_item", "snapshot_item", "snapshot_complete"],
        ports,
        generation,
    );
    assert_ne!(generation, initial_generation);
    assert_ne!(replacement_id, initial_id);
    assert_eq!(ping(&mut held), "initial");
    assert_eq!(
        ping(&mut TcpStream::connect(ports[0]).unwrap()),
        "replacement"
    );
    held.write_all(b"close\n").unwrap();
    held.shutdown(Shutdown::Write).unwrap();
    assert_eq!(held.read(&mut [0; 1]).unwrap(), 0);
    drop(held);
    wait("old generation retires", || {
        (!kernel
            .router()
            .is_valid_instance_for_domain("binding_owner", initial_generation))
        .then_some(())
    });
    assert_eq!(start.entries("events"), initial_events);

    // A second empty snapshot fences all earlier publications to the unrelated domain.
    control.request(
        KERNEL_EVENTS_TARGET,
        MSG_UNSUBSCRIBE_DOMAIN_EVENTS,
        json!({}),
        json!({}),
    );
    let resubscribed = control.request(
        KERNEL_EVENTS_TARGET,
        MSG_SUBSCRIBE_DOMAIN_EVENTS,
        json!({}),
        json!({}),
    );
    assert_ne!(
        resubscribed["subscription_id"],
        unrelated["subscription_id"]
    );
    let empty = control.next_domain_event();
    assert_eq!(empty["subscription_id"], resubscribed["subscription_id"]);
    assert_eq!(empty["kind"], "snapshot_complete");

    control.pipe.send_one(
        vec!["binding_owner.fixture".into()],
        "Fixture",
        json!({}),
        json!({"op":"fault"}),
    );
    wait("supervisor records a real child exit", || {
        (kernel.router().domain_status("binding_owner") == Some(DomainStatus::Faulted)
            && supervisor.get_pid("binding_owner").is_none())
        .then_some(())
    });
    let resumed = fixture(root.path(), lang, "unsubscribe", ports);
    supervisor
        .spawn_process_domain(resumed.spec.clone())
        .unwrap();
    let unsubscribed_id = resumed.ready();
    let barrier = Barrier::new(2);
    let resub = std::thread::scope(|scope| {
        let release = scope.spawn(|| {
            barrier.wait();
            resumed.signal("go");
        });
        barrier.wait();
        let result = control.request(
            "binding_owner.fixture",
            "Fixture",
            json!({}),
            json!({"op":"subscribe"}),
        );
        release.join().unwrap();
        result
    });
    let third_generation = kernel.router().domain_instance_id("binding_owner").unwrap();
    assert_ne!(third_generation, generation);
    let latest_id = &resub["subscription_id"];
    assert_ne!(*latest_id, unsubscribed_id);
    let latest = resumed.events(3, latest_id);
    let kinds = if latest[0]["kind"] == "snapshot_complete" {
        ["snapshot_complete", "change", "change"]
    } else {
        ["snapshot_item", "snapshot_item", "snapshot_complete"]
    };
    assert_port_events(&latest, kinds, ports, third_generation);
    assert_eq!(
        resumed.events(1, &unsubscribed_id).len(),
        1,
        "only the originally accepted empty snapshot"
    );

    let deadline = Instant::now() + WAIT;
    loop {
        let valid = |message: &KernelMessage| {
            message.target == "kernel.observer"
                && message.data["message_type"] == "DomainStatusChanged"
                && message.data["details"]["domain_id"] == "binding_owner"
        };
        if observer.events.iter().any(valid) {
            break;
        }
        if let KernelToDomainFrame::Deliver(message) = observer.next(deadline) {
            observer.events.push(message);
        }
    }
}
