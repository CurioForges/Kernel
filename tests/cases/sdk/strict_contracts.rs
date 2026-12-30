use atelier_kernel::{
    AtelierKernel, ContractStatus as Status, DomainPipeClient, DomainProcessSpec,
    KernelToDomainFrame, MessageReceipt,
};
use serde_json::{Value, json};
use std::{
    path::{Path, PathBuf},
    thread,
    time::{Duration, Instant},
};

const PYTHON: &str = r#"
import asyncio, json, os, sys
from decimal import Decimal
from pathlib import Path
from atelier_sdk import AtelierDomain, DomainExecutionFailed, DomainRequestError

config = json.loads(Path(sys.argv[1]).read_text())
prefix = sys.argv[2]
domain = AtelierDomain("fixture")
calls = 0
stream_step = 0
events = []
session_resources = set()
session_destroyed = None
session_released = None
session_abandoned = None
ordinary_released = None

async def exercise(msg):
    global calls
    calls += 1
    action = msg.data.get("action")
    if action == "bad_result":
        return {"secret_result": "fixture secret"}
    if action == "fail":
        raise DomainExecutionFailed({"code": "fixture_failed"})
    if action == "hold":
        while not Path(prefix + ".reply").exists():
            await asyncio.sleep(0.005)
    return {"value": msg.data["value"]} if "value" in msg.data else {"text": msg.data["text"]}

async def discover(msg):
    try:
        return await domain.query_handlers(**msg.data)
    except DomainRequestError as error:
        return {"status": error.status, "error": error.data["error"]}

class UnprintableError(Exception):
    def __str__(self):
        raise ValueError("cannot format error")

class InvalidResult(dict):
    def items(self):
        raise ValueError("encoding diagnostic \ud800")

def terminal_encoding(msg):
    kind = msg.data["kind"]
    if kind == "exit":
        os._exit(17)
    if kind == "legal":
        raise DomainExecutionFailed({"code": "expected", "details": [None, False, 4]})
    if kind == "unprintable_error":
        raise UnprintableError()
    if kind == "surrogate_error":
        raise RuntimeError("application diagnostic \ud800")
    if kind == "surrogate_encoding":
        return InvalidResult(value=1)
    if kind == "cycle":
        value = []
        value.append(value)
    elif kind == "decimal":
        value = Decimal("1.25")
    else:
        value = float(kind)
    payload = {"value": value}
    if msg.data["failure"]:
        raise DomainExecutionFailed(payload)
    return payload

async def sized_response(msg):
    if msg.data.get("disconnect"):
        domain.shutdown()
        await asyncio.sleep(60)
    failure = msg.data.get("failure", False)
    size = msg.data["wire_bytes"]
    payload = {"payload": "\u00e9" * (size // 2) + "x" * (size % 2)}
    if failure:
        raise DomainExecutionFailed(payload)
    return payload

async def sized_bridge(msg):
    try:
        receipt = await domain.request("fixture.sized_response", "SizedResponse", {}, msg.data)
        payload = receipt["data"]["payload"]
        return {"status": receipt["status"], "payload_bytes": len(payload.encode("utf-8"))}
    except DomainRequestError as error:
        return {"status": error.status, "data": error.data, "message_id": error.message_id}

async def bridge(msg):
    query = await domain.query_handlers(target="fixture.exercise")
    version = query["handlers"][0]["contract"]["version"]
    try:
        if "scalar" in msg.data:
            receipt = await domain.request("fixture.scalar", "Scalar", {}, msg.data["scalar"])
        else:
            receipt = await domain.request("fixture.exercise", "Exercise", {}, msg.data)
        return {"status": receipt["status"], "result": receipt["data"], "version": version}
    except DomainRequestError as error:
        return {"status": error.status, "result": error.data, "version": version}

async def stream_values(msg):
    global stream_step
    stream_step = 0
    if msg.data == "oversize":
        await domain.emit_stream(msg.message_id, "x" * (16 * 1024 * 1024))
    if msg.data != "empty":
        for value in (7, 9):
            stream_step += 1
            try:
                await domain.emit_stream(msg.message_id, value)
            except DomainExecutionFailed:
                if msg.data == "abort":
                    ordinary_released.set()
                raise
            if msg.data == "fail":
                raise DomainExecutionFailed({"error": "fixture_interrupted"})
    return stream_step

async def stream_bridge(msg):
    global ordinary_released
    if msg.data == "abort":
        ordinary_released = asyncio.Event()
        entered = asyncio.Event()
        async def pause(_):
            entered.set()
            await asyncio.Event().wait()
        task = asyncio.create_task(domain.request("fixture.stream_values", "Values", {}, "abort", on_chunk=pause))
        await entered.wait()
        task.cancel()
        try:
            await task
        except asyncio.CancelledError:
            await ordinary_released.wait()
            return {"status": "abandoned"}
    values = []
    async def consume(value):
        probe = await domain.request("fixture.stream_probe", "Probe")
        values.append([value, probe["data"]])
    try:
        result = await domain.request("fixture.stream_values", "Values", {}, msg.data, on_chunk=consume)
        return {"values": values, "status": result["status"], "terminal": result["data"]}
    except DomainRequestError as error:
        return {"values": values, "status": error.status, "terminal": error.data}

async def session_work(msg):
    if msg.opening:
        session_resources.add(msg.session_id)
    if msg.session_id not in session_resources:
        raise DomainExecutionFailed({"error": "fixture_resource_missing"})
    if isinstance(msg.data, dict) and msg.data.get("exit"):
        os._exit(17)
    if msg.message_type == "SessionValues":
        try:
            for value in (7, 9):
                await domain.emit_stream(msg.message_id, value)
        finally:
            if msg.data == "cancel":
                session_released.set()
                Path(prefix + ".session_released").touch()
            elif msg.data == "abandon":
                session_abandoned.set()
    return 7

def session_event(event):
    if event.get("event_type") == "SessionDestroyed":
        session_resources.discard(event["object"]["id"])
        session_destroyed.set()
        Path(prefix + ".session_destroyed").touch()

async def session_bridge(msg):
    target = "fixture.session_work"
    first = (await domain.open_session(target, "SessionWork"))["data"]["session_id"]
    second = (await domain.open_session(target, "SessionWork"))["data"]["session_id"]
    values = []
    await domain.request(target, "SessionValues", {}, "keep", session={"operation": "call", "session_id": second}, on_chunk=values.append)
    close_task = None
    async def consume(_):
        nonlocal close_task
        close_task = asyncio.create_task(domain.close_session(target, first))
        await asyncio.shield(close_task)
    try:
        await domain.request(target, "SessionValues", {}, "cancel", session={"operation": "call", "session_id": first}, on_chunk=consume)
    except DomainRequestError as error:
        cancelled = error.data["error"]
    await close_task
    await session_released.wait()
    await session_destroyed.wait()
    observed = asyncio.Event()
    async def paused(_):
        observed.set()
        await asyncio.Event().wait()
    abandoned = asyncio.create_task(
        domain.request(target, "SessionValues", {}, "abandon", session={"operation": "call", "session_id": second}, on_chunk=paused)
    )
    await observed.wait()
    abandoned.cancel()
    try:
        await abandoned
    except asyncio.CancelledError:
        pass
    await session_abandoned.wait()
    result = await domain.request(target, "SessionWork", session={"operation": "call", "session_id": second})
    again = await domain.close_session(target, first)
    await domain.close_session(target, second)
    await domain.unsubscribe_domain_events()
    return {"cancelled": cancelled, "values": values, "other": result["data"],
            "distinct": first != second, "released": first not in session_resources,
            "idempotent": not again["data"]["closed"], "abandoned": session_abandoned.is_set()}

async def start():
    global session_destroyed, session_released, session_abandoned
    if any(definition["name"] == "session_bridge" for definition in config["handlers"]):
        session_destroyed = asyncio.Event()
        session_released = asyncio.Event()
        session_abandoned = asyncio.Event()
        domain.on_domain_event(session_event)
        await domain.subscribe_domain_events()
    if any(definition["name"] == "events" for definition in config["handlers"]):
        for kind, on, subscribe in [
            ("log", domain.on_log, domain.subscribe_logs),
            ("notify", domain.on_notify, domain.subscribe_notify),
            ("observation", domain.on_observation, domain.subscribe_observer),
            ("telemetry", domain.on_telemetry, domain.subscribe_telemetry),
        ]:
            on(lambda payload, kind=kind: events.append([kind, payload]))
            await subscribe()
    Path(prefix + ".started").touch()
    if config["gate_start"]:
        while not Path(prefix + ".release").exists():
            await asyncio.sleep(0.005)

for definition in config["handlers"]:
    name = definition["name"]
    domain.handler(name, definition)({
        "read": lambda msg: {"calls": calls}, "bridge": bridge, "discover": discover, "scalar": lambda msg: msg.data,
        "collision": lambda msg: msg.data, "events": lambda msg: list(events),
        "terminal_encoding": terminal_encoding, "sized_response": sized_response, "sized_bridge": sized_bridge,
        "stream_values": stream_values, "stream_bridge": stream_bridge,
        "stream_probe": lambda msg: stream_step,
        "session_work": session_work, "session_bridge": session_bridge,
    }.get(name, exercise))
asyncio.run(domain.run_async(on_start=start))
"#;

const NODE: &str = r#"
const fs = require("node:fs");
const { AtelierDomain, DomainExecutionFailed, DomainRequestError } = require(process.argv[1]);
const config = JSON.parse(fs.readFileSync(process.argv[2], "utf8"));
const prefix = process.argv[3];
const domain = new AtelierDomain("fixture");
const delay = () => new Promise(resolve => setTimeout(resolve, 5));
let calls = 0;
let streamStep = 0;
const sessionResources = new Set();
let destroyed;
let released;
let abandon;
const sessionDestroyed = new Promise(resolve => { destroyed = resolve; });
const sessionReleased = new Promise(resolve => { released = resolve; });
const sessionAbandoned = new Promise(resolve => { abandon = resolve; });
const events = [];
async function exercise(msg) {
    calls++;
    if (msg.data.action === "bad_result") return { secret_result: "fixture secret" };
    if (msg.data.action === "fail") throw new DomainExecutionFailed({ code: "fixture_failed" });
    if (msg.data.action === "hold") {
        while (!fs.existsSync(prefix + ".reply")) await delay();
    }
    return "value" in msg.data ? { value: msg.data.value } : { text: msg.data.text };
}
async function discover(msg) {
    try {
        return await domain.queryHandlers(msg.data);
    } catch (error) {
        return { status: error.status, error: error.data.error };
    }
}
function terminalEncoding(msg) {
    const { kind, failure } = msg.data;
    // A crash interrupts the active FFI call without running JS shutdown hooks.
    if (kind === "exit") process.kill(process.pid, "SIGKILL");
    if (kind === "legal") {
        throw new DomainExecutionFailed({ code: "expected", details: [null, false, 4] });
    }
    if (kind === "unprintable_error") throw Object.create(null);
    if (kind === "unprintable_toJSON") {
        return { toJSON() { throw Object.create(null); } };
    }
    if (kind === "frame_identity") {
        msg.message_id = "local-id";
        msg.target = "fixture.local_copy";
        return { value: 1 };
    }
    if (kind === "json_semantics") {
        let first = true;
        return {
            toJSON() {
                if (!first) throw new Error("successful result was serialized twice");
                first = false;
                return { missing: undefined, fn() {}, nonfinite: Infinity };
            },
        };
    }
    if (kind === "mutated") {
        const payload = { value: 1 };
        const error = new DomainExecutionFailed(payload);
        payload.value = 1n;
        throw error;
    }
    if (kind === "toJSON") {
        let first = true;
        const error = new DomainExecutionFailed({
            toJSON() {
                if (!first) throw new Error("second serialization failed");
                first = false;
                return { value: 1 };
            },
        });
        throw error;
    }
    const payload = { value: 1n };
    if (kind === "cycle") payload.value = payload;
    if (failure) throw new DomainExecutionFailed(payload);
    return payload;
}
function sizedResponse(msg) {
    const { wire_bytes: wireBytes, failure } = msg.data;
    const size = wireBytes;
    const payload = { payload: "\u00e9".repeat(Math.floor(size / 2)) + "x".repeat(size % 2) };
    if (failure) throw new DomainExecutionFailed(payload);
    return payload;
}
async function sizedBridge(msg) {
    try {
        const receipt = await domain.request("fixture.sized_response", "SizedResponse", {}, msg.data);
        return { status: receipt.status, payload_bytes: Buffer.byteLength(receipt.data.payload, "utf8") };
    } catch (error) {
        if (!(error instanceof DomainRequestError)) throw error;
        return { status: error.status, data: error.data, message_id: error.message_id };
    }
}
async function bridge(msg) {
    const query = await domain.queryHandlers({ target: "fixture.exercise" });
    const version = query.handlers[0].contract.version;
    try {
        const receipt = "scalar" in msg.data
            ? await domain.request("fixture.scalar", "Scalar", {}, msg.data.scalar)
            : await domain.request("fixture.exercise", "Exercise", {}, msg.data);
        return { status: receipt.status, result: receipt.data, version };
    } catch (error) {
        return { status: error.status, result: error.data, version };
    }
}
let ordinaryRelease;
async function streamValues(msg) {
    streamStep = 0;
    if (msg.data === "oversize") {
        await domain.emitStream(msg.message_id, "x".repeat(16 * 1024 * 1024));
    }
    if (msg.data !== "empty") {
        for (const value of [7, 9]) {
            streamStep++;
            try {
                await domain.emitStream(msg.message_id, value);
            } catch (error) {
                if (msg.data === "abort") ordinaryRelease();
                throw error;
            }
            if (msg.data === "fail") throw new DomainExecutionFailed({ error: "fixture_interrupted" });
        }
    }
    return streamStep;
}
async function streamBridge(msg) {
    if (msg.data === "abort") {
        const released = new Promise(resolve => { ordinaryRelease = resolve; });
        const abort = new AbortController();
        try {
            await domain.request("fixture.stream_values", "Values", {}, "abort", {
                signal: abort.signal,
                onChunk: () => { abort.abort(); return new Promise(() => {}); },
            });
        } catch (error) {
            if (error.status !== "invocation_abandoned") throw error;
            await released;
            return { status: "abandoned" };
        }
    }
    const values = [];
    const onChunk = async (value) => {
        const probe = await domain.request("fixture.stream_probe", "Probe");
        values.push([value, probe.data]);
    };
    try {
        const result = await domain.request("fixture.stream_values", "Values", {}, msg.data, { onChunk });
        return { values, status: result.status, terminal: result.data };
    } catch (error) {
        if (!(error instanceof DomainRequestError)) throw error;
        return { values, status: error.status, terminal: error.data };
    }
}
async function sessionWork(msg) {
    if (msg.session.opening) sessionResources.add(msg.session.session_id);
    if (!sessionResources.has(msg.session.session_id)) throw new DomainExecutionFailed({ error: "fixture_resource_missing" });
    if (msg.data?.exit) process.kill(process.pid, "SIGKILL");
    if (msg.message_type === "SessionValues") {
        try {
            for (const value of [7, 9]) await domain.emitStream(msg.message_id, value);
        } finally {
            if (msg.data === "cancel") released();
            if (msg.data === "abandon") abandon();
        }
    }
    return 7;
}
async function sessionBridge() {
    const target = "fixture.session_work";
    const first = (await domain.openSession(target, "SessionWork")).data.session_id;
    const second = (await domain.openSession(target, "SessionWork")).data.session_id;
    const values = [];
    await domain.request(target, "SessionValues", {}, "keep", { session: { operation: "call", session_id: second }, onChunk: value => { values.push(value); } });
    let close;
    let cancelled;
    try {
        await domain.request(target, "SessionValues", {}, "cancel", { session: { operation: "call", session_id: first },
            onChunk: () => { close = domain.closeSession(target, first); return close; },
        });
    } catch (error) {
        cancelled = error.data.error;
    }
    await close;
    await sessionReleased;
    await sessionDestroyed;
    const abort = new AbortController();
    let abandoned = false;
    try {
        await domain.request(target, "SessionValues", {}, "abandon", { session: { operation: "call", session_id: second },
            signal: abort.signal,
            onChunk: () => { abort.abort(); return new Promise(() => {}); },
        });
    } catch (error) {
        abandoned = error.status === "invocation_abandoned";
    }
    await sessionAbandoned;
    const other = await domain.request(target, "SessionWork", {}, {}, { session: { operation: "call", session_id: second } });
    const again = await domain.closeSession(target, first);
    await domain.closeSession(target, second);
    await domain.unsubscribeDomainEvents();
    return { cancelled, values, other: other.data, distinct: first !== second,
        released: !sessionResources.has(first), idempotent: !again.data.closed, abandoned };
}
const callbacks = {
    read: () => ({ calls }), bridge, discover, scalar: msg => msg.data,
    collision: msg => msg.data, events: () => events.slice(), terminal_encoding: terminalEncoding,
    sized_response: sizedResponse, sized_bridge: sizedBridge,
    stream_values: streamValues, stream_bridge: streamBridge, stream_probe: () => streamStep,
    session_work: sessionWork, session_bridge: sessionBridge,
};
for (const definition of config.handlers) {
    domain.handler(definition.name, callbacks[definition.name] || exercise, definition);
}
domain.runAsync({onStart: async () => {
    if (config.handlers.some(definition => definition.name === "session_bridge")) {
        domain.onDomainEvent(event => {
            if (event.event_type === "SessionDestroyed") {
                sessionResources.delete(event.object.id);
                destroyed();
            }
        });
        await domain.subscribeDomainEvents();
    }
    if (config.handlers.some(definition => definition.name === "events")) {
        for (const [kind, subscribe] of [
            ["log", "subscribeLogs"], ["notify", "subscribeNotify"],
            ["observation", "subscribeObserver"], ["telemetry", "subscribeTelemetry"],
        ]) {
            domain.on(kind, payload => events.push([kind, payload]));
            await domain[subscribe]();
        }
    }
    fs.writeFileSync(prefix + ".started", "");
    if (config.gate_start) {
        while (!fs.existsSync(prefix + ".release")) await delay();
    }
}}).catch(error => { console.error(error); process.exitCode = 1; });
"#;

fn object(field: &str, schema: Value) -> Value {
    json!({"type": "object", "required": [field], "properties": {(field): schema}})
}

fn definitions(version: u64) -> Value {
    let (field, value_type, example) = if version == 1 {
        ("value", "integer", json!({"value": 4}))
    } else {
        ("text", "string", json!({"text": "updated"}))
    };
    let mut input = object(field, json!({"$ref": "#/$defs/value"}));
    input["$defs"] = json!({"value": {"type": value_type}});
    input["properties"]["action"] = json!({"enum": ["bad_result", "fail", "hold"]});
    input["additionalProperties"] = json!(false);
    let mut result = object(field, json!({"type": value_type}));
    result["unevaluatedProperties"] = json!(false);
    json!([
        {"name": "exercise", "purpose": "Exercise the declared contract", "version": version, "messages": [{
            "message_type": "Exercise", "params_schema": {"const": {}}, "data_schema": input,
            "result_schema": result, "example": {"params": {}, "data": example, "result": example},
        }]},
        {"name": "read", "purpose": "Count actual executions", "version": 1, "messages": [{
            "message_type": "Read", "params_schema": {"const": {}}, "data_schema": {"const": {}},
            "result_schema": object("calls", json!({"type":"integer"})),
            "example": {"params": {}, "data": {}, "result": {"calls": 0}},
        }]},
        {"name": "bridge", "purpose": "Call the fixture using the loaded SDK", "version": 1, "messages": [{
            "message_type": "Bridge", "params_schema": {"const": {}}, "data_schema": {"type": "object"},
            "result_schema": object("status", json!({"type":"string"})),
            "example": {"params": {}, "data": example, "result": {"status": "completed"}},
        }]},
        {"name": "scalar", "purpose": "Echo a boolean or null", "version": 1, "messages": [{
            "message_type": "Scalar", "params_schema": {"const": {}}, "data_schema": {"type": ["null", "boolean"]},
            "result_schema": {"type": ["null", "boolean"]},
            "example": {"params": {}, "data": false, "result": false},
        }, {
            "message_type_mode": "caller_defined", "params_schema": {"const": {}},
            "data_schema": {"const": false}, "result_schema": {"const": false},
            "example": {"params": {}, "data": false, "result": false},
        }]},
    ])
}

#[derive(Debug, Clone, Copy)]
enum Sdk {
    Python,
    Node,
    Rust,
}

fn spec(sdk: Sdk, dir: &Path, tag: &str, handlers: Value, gate_start: bool) -> DomainProcessSpec {
    let path = dir.join(format!("{tag}.json"));
    std::fs::write(
        &path,
        json!({"handlers": handlers, "gate_start": gate_start}).to_string(),
    )
    .unwrap();
    let sdk_path = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/ffi");
    let executable = sdk_path
        .join("../../target/debug/examples")
        .join(if cfg!(windows) {
            "domain.exe"
        } else {
            "domain"
        });
    let (command, mut args): (String, Vec<String>) = match sdk {
        Sdk::Python => (
            if cfg!(windows) { "python" } else { "python3" }.into(),
            vec!["-c".into(), PYTHON.into()],
        ),
        Sdk::Node => (
            "node".into(),
            vec![
                "-e".into(),
                NODE.into(),
                sdk_path.join("nodejs").to_string_lossy().into_owned(),
            ],
        ),
        Sdk::Rust => (
            executable.to_string_lossy().into_owned(),
            vec!["--strict-contract-fixture".into()],
        ),
    };
    args.push(path.to_string_lossy().into_owned());
    args.push(dir.join(tag).to_string_lossy().into_owned());
    let mut spec = DomainProcessSpec::new("fixture", command, args);
    spec.env.insert(
        "PYTHONPATH".into(),
        sdk_path.join("python").to_string_lossy().into_owned(),
    );
    spec.auto_restart = false;
    spec
}

const WIRE_FIXTURE: &str = "ATELIER_TEST_INVOCATION_WIRE";

fn traced_spec(mut spec: DomainProcessSpec, test: &str, dir: &Path) -> DomainProcessSpec {
    spec.env.insert(WIRE_FIXTURE.into(), json!({
        "command": spec.command, "args": spec.args, "dir": dir,
    }).to_string());
    spec.command = std::env::current_exe().unwrap().to_string_lossy().into_owned();
    spec.args = vec!["--ignored".into(), "--exact".into(), format!("strict_contracts::{test}")];
    spec
}

fn relay_wire_fixture() -> bool {
    use atelier_kernel::edge::endpoint::{bind, endpoint_path};
    use std::io::{Read, Write};

    let Ok(config) = std::env::var(WIRE_FIXTURE) else { return false; };
    let config: Value = serde_json::from_str(&config).unwrap();
    let dir = PathBuf::from(config["dir"].as_str().unwrap());
    let nonce = uuid::Uuid::new_v4().simple().to_string();
    let input = endpoint_path("wire", &format!("{}-in", &nonce[..8]));
    let output = endpoint_path("wire", &format!("{}-out", &nonce[..8]));
    let mut input_listener = bind(&input).unwrap();
    let mut output_listener = bind(&output).unwrap();

    fn kernel_pipe(path: &str) -> impl Read + Write + Send + 'static {
        let path = std::env::var(path).unwrap();
        #[cfg(unix)]
        return std::os::unix::net::UnixStream::connect(path).unwrap();
        #[cfg(windows)]
        return std::fs::OpenOptions::new().read(true).write(true).open(path).unwrap();
    }

    let kernel_input = kernel_pipe("ATELIER_IPC_IN");
    let kernel_output = kernel_pipe("ATELIER_IPC_OUT");
    let mut domain = std::process::Command::new(config["command"].as_str().unwrap())
        .args(config["args"].as_array().unwrap().iter().map(|arg| arg.as_str().unwrap()))
        .env_remove(WIRE_FIXTURE)
        .env("ATELIER_IPC_IN", input)
        .env("ATELIER_IPC_OUT", output)
        .spawn().unwrap();
    let domain_input = input_listener.accept().unwrap();
    let domain_output = output_listener.accept().unwrap();

    fn relay(input: impl Read, mut output: impl Write, file: PathBuf) -> std::io::Result<()> {
        let mut trace = std::fs::File::create(file)?;
        let mut reader = input;
        while let Some(parts) = atelier_client::wire::read(&mut reader)? {
            parts.write(&mut trace)?;
            parts.write(&mut output)?;
        }
        Ok(())
    }

    let to_domain = dir.join("wire-delivery.ipc");
    let to_kernel = dir.join("wire-submission.ipc");
    // Own the SDK write endpoint for the lifetime of the managed relay. A worker
    // finishing on kernel EOF must not independently disconnect the Rust SDK.
    let mut domain_input = domain_input;
    thread::scope(|scope| {
        scope.spawn(|| relay(kernel_input, &mut domain_input, to_domain));
        scope.spawn(|| relay(domain_output, kernel_output, to_kernel));
        assert!(domain.wait().unwrap().success());
    });
    true
}

fn assert_business_wire(dir: &Path, expected: &[(&str, Option<&str>, bool)]) {
    let read = |name| {
        let mut file = std::fs::File::open(dir.join(name)).unwrap();
        let mut frames = Vec::new();
        while let Some(parts) = atelier_client::wire::read(&mut file).unwrap() {
            frames.push(parts.decode().unwrap());
        }
        frames
    };
    let sends = read("wire-submission.ipc");
    let deliveries = read("wire-delivery.ipc");
    if expected.iter().all(|(_, operation, _)| operation.is_none()) {
        assert!(!sends.iter().any(|frame| frame["message_type"] == "SubscribeDomainEvents"));
        let abandoned = sends.iter().find(|frame| frame["message_type"] == "Values" && frame["data"] == "abort").unwrap();
        let failure = deliveries.iter().find(|frame| frame["frame_type"] == "receipt"
            && frame["seq"] == abandoned["seq"] && frame["status"] == "execution_failed").unwrap();
        assert_eq!(failure["data"]["error"], "invocation_cancelled");
        assert!(deliveries.iter().any(|frame| frame["frame_type"] == "cancel_invocation"
            && frame["message_id"] == failure["message_id"] && frame["cause"] == "invocation_cancelled"));
    }
    for &(kind, operation, streaming) in expected {
        let send = sends.iter().find(|frame|
            frame["message_type"] == kind && frame["session"]["operation"].as_str() == operation
        ).unwrap_or_else(|| panic!("no SDK submission for {kind} {operation:?}"));
        assert_eq!(send["frame_type"], "send");
        assert_eq!(send.get("accepts_stream").and_then(Value::as_bool), streaming.then_some(true));
        assert!(send.get("result_mode").is_none());
        let receipt = deliveries.iter().find(|frame|
            frame["frame_type"] == "receipt" && frame["seq"] == send["seq"] && frame["status"] == "completed"
        ).expect("completed SDK request");
        let delivery = deliveries.iter().find(|frame|
            frame.get("source_domain").is_some()
                && frame["message_type"] == kind && frame["message_id"] == receipt["message_id"]
        ).expect("actual IPC delivery for the same message");
        assert_eq!(delivery["frame_type"], "deliver");
        assert_eq!(delivery.get("result_mode").and_then(Value::as_str), streaming.then_some("stream"));
        assert_eq!(delivery.get("session").is_some(), operation.is_some());
        if operation == Some("call") {
            assert_eq!(delivery["session"]["session_id"], send["session"]["session_id"]);
        }
    }
}

fn wait(mut condition: impl FnMut() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(8);
    while !condition() {
        assert!(
            Instant::now() < deadline,
            "fixture did not reach the expected state"
        );
        thread::sleep(Duration::from_millis(5));
    }
}

fn receipt(client: &DomainPipeClient, id: &str, status: Option<Status>) -> MessageReceipt {
    receipt_with_timeout(client, id, status, Duration::from_secs(5))
}

fn receipt_with_timeout(
    client: &DomainPipeClient,
    id: &str,
    status: Option<Status>,
    timeout: Duration,
) -> MessageReceipt {
    let deadline = Instant::now() + timeout;
    loop {
        let frame = client
            .recv_frame_timeout(deadline.saturating_duration_since(Instant::now()))
            .unwrap();
        if let KernelToDomainFrame::Receipt(r) = frame
            && r.message_id == id
            && status.map_or_else(|| r.status.is_terminal(), |s| s == r.status)
        {
            return r;
        }
    }
}

fn call(client: &DomainPipeClient, target: &str, kind: &str, data: Value) -> MessageReceipt {
    let id = client.send_one(vec![target.into()], kind, json!({}), data);
    receipt(client, &id, None)
}

#[test]
fn caller_defined_types_use_the_published_input_and_result_contract() {
    let kernel = AtelierKernel::new_in_memory().unwrap();
    let worker = kernel.attach_domain("worker");
    let caller = kernel.attach_domain("caller");
    let registration = worker.register_handlers(&[json!({
        "name": "work", "version": 1, "purpose": "Exercise fixed and caller-defined types",
        "messages": [{
            "message_type": "Fixed", "params_schema": {"const": {}},
            "data_schema": {"const": 1}, "result_schema": {"const": 2},
            "example": {"params": {}, "data": 1, "result": 2},
        }, {
            "message_type_mode": "caller_defined", "params_schema": {"const": {"label": "test"}},
            "data_schema": {"const": "input"}, "result_schema": {"const": "output"},
            "example": {"params": {"label": "test"}, "data": "input", "result": "output"},
        }],
    })]);
    receipt(&worker, &registration, Some(Status::Completed));
    let help = kernel.router().query_handlers(&json!({"target":"worker.work", "view":"directory"})).unwrap();
    assert_eq!(help["handlers"][0]["message_types"], json!(["Fixed"]));
    assert_eq!(help["handlers"][0]["caller_defined_message_types"], true);

    let target = "worker.work";
    let send = |kind, params, data| caller.send_one(vec![target.into()], kind, params, data);
    for (kind, params, data, field) in [
        ("Custom", json!({}), json!("input"), "params"),
        ("Custom", json!({"label":"test"}), json!(1), "data"),
        ("Fixed", json!({"label":"test"}), json!("input"), "params"),
    ] {
        let id = send(kind, params, data);
        let failure = receipt(&caller, &id, Some(Status::ContractInvalid));
        assert_eq!(failure.data.unwrap()["field"], field);
    }
    assert!(worker.drain_frames().is_empty());

    for (kind, params, data, output, status) in [
        ("Fixed", json!({}), json!(1), json!(2), Status::Completed),
        ("Custom", json!({"label":"test"}), json!("input"), json!("output"), Status::Completed),
        ("Custom", json!({"label":"test"}), json!("input"), json!(2), Status::ResponseContractInvalid),
    ] {
        let id = send(kind, params, data);
        let KernelToDomainFrame::Deliver(delivered) = worker.recv_frame_timeout(Duration::from_secs(5)).unwrap() else {
            panic!("expected an invocation");
        };
        assert_eq!(delivered.message_id, id);
        assert_eq!(delivered.message_type, kind);
        worker.report_receipt(&id, target, Status::Received, None);
        worker.report_receipt(&id, target, Status::Started, None);
        worker.report_receipt(&id, target, Status::Completed, Some(output));
        receipt(&caller, &id, Some(status));
    }
}

#[test]
fn former_web_ui_addresses_use_registered_business_handlers() {
    use atelier_kernel::{DeliveryPolicy, ReceiptTransition};

    let kernel = AtelierKernel::new_in_memory().unwrap();
    let caller = kernel.attach_domain("caller");
    let bare_address = call(&caller, "web_ui", "MetricTick", json!({}));
    assert_eq!(bare_address.status, Status::TargetInvalid);
    let worker = kernel.attach_domain("web_ui");
    let routes = [("metric_tick", "MetricTick"), ("push_alert", "PushAlert")];
    let handlers = routes.map(|(name, kind)| {
        json!({
            "name": name, "version": 1, "purpose": "Exercise ordinary business routing",
            "messages": [{
                "message_type": kind, "params_schema": {"const": {}},
                "data_schema": {"const": {"input": 7}}, "result_schema": {"const": {"output": 8}},
                "example": {"params": {}, "data": {"input": 7}, "result": {"output": 8}},
            }],
        })
    });
    let registration = worker.register_handlers(&handlers);
    assert_eq!(
        receipt(&worker, &registration, None).status,
        Status::Completed
    );

    for (name, kind) in routes {
        let target = format!("web_ui.{name}");
        let invalid = call(&caller, &target, kind, json!({"input": 0}));
        assert_eq!(invalid.status, Status::ContractInvalid);
        assert_eq!(invalid.data.unwrap()["field"], "data");

        let id = caller.send_one(vec![target.clone()], kind, json!({}), json!({"input": 7}));
        let frame = worker.recv_frame_timeout(Duration::from_secs(5)).unwrap();
        let KernelToDomainFrame::Deliver(delivered) = frame else {
            panic!("expected delivery to {target}");
        };
        assert_eq!(delivered.message_id, id);
        assert_eq!(delivered.target, target);
        assert_eq!(delivered.message_type, kind);
        assert_eq!(delivered.data, json!({"input": 7}));
        assert_eq!(delivered.delivery, DeliveryPolicy::Durable);
        assert!(matches!(
            kernel
                .ledger()
                .advance_status("kernel", &id, &target, Status::Received, None),
            ReceiptTransition::UnauthorizedTarget
        ));

        let result = json!({"output": 8});
        worker.report_receipt(&id, &target, Status::Received, None);
        worker.report_receipt(&id, &target, Status::Started, None);
        worker.report_receipt(&id, &target, Status::Completed, Some(result.clone()));
        for status in [
            Status::Sent,
            Status::Received,
            Status::Started,
            Status::Completed,
        ] {
            let arrived = receipt(&caller, &id, Some(status));
            assert_eq!(arrived.target, target);
            if status == Status::Completed {
                assert_eq!(arrived.data, Some(result.clone()));
            }
        }
    }
}

#[test]
fn a_session_bound_to_an_application_route_keeps_its_actual_receipt_owner() {
    use atelier_kernel::core::protocol::{DomainToKernelFrame, OutboundMessage, SessionOperation};
    let kernel = AtelierKernel::new_in_memory().unwrap();
    let caller = kernel.attach_domain("session_caller");
    let worker = kernel.attach_domain("session_worker");
    let target = "session_worker.work";
    let registration = worker.register_handlers(&[json!({
        "name":"work", "purpose":"Exercise session receipt ownership", "version":1,
        "messages":[{"message_type":"Run", "interaction_mode":"session", "params_schema":true,
            "data_schema":true, "result_schema":true, "example":{"params":{},"data":{},"result":{}}}],
    })]);
    receipt(&worker, &registration, Some(Status::Completed));
    for client in [&caller, &worker] {
        assert_eq!(call(client, "kernel.events", "SubscribeDomainEvents", json!({})).status, Status::Completed);
    }
    let submit = |operation| {
        kernel.router().handle_frame_for_instance(caller.domain_id(), caller.instance_id(), DomainToKernelFrame::Send(OutboundMessage {
            context: json!({"root":true}), session: Some(operation), accepts_stream: false,
            seq: caller.next_seq(), targets: vec![target.into()], message_type: "Run".into(), delivery: None,
            params: json!({}), data: json!({}),
        })).unwrap().pop().unwrap()
    };
    let opening = submit(SessionOperation::Open);
    loop {
        if matches!(worker.recv_frame_timeout(Duration::from_secs(5)).unwrap(), KernelToDomainFrame::Deliver(m) if m.message_id == opening) {
            break;
        }
    }
    for status in [Status::Received, Status::Started, Status::Completed] {
        worker.report_receipt(&opening, target, status, (status == Status::Completed).then(|| json!({})));
    }
    let opened = receipt(&caller, &opening, Some(Status::Completed)).data.unwrap();
    let closed = submit(SessionOperation::Close { session_id: opened["session_id"].as_str().unwrap().into() });
    assert_eq!(receipt(&caller, &closed, Some(Status::Completed)).data, Some(json!({"closed":true})));
}

#[test]
fn native_sessions_require_both_subscriptions_and_cancel_only_the_closed_session() {
    use atelier_kernel::core::protocol::{SessionOperation};
    use atelier_kernel::{DeliveryPolicy, DomainToKernelFrame, OutboundMessage};

    let root = tempfile::tempdir().unwrap();
    let db_path = root.path().join("kernel.db");
    let kernel = AtelierKernel::open_with_db(&db_path).unwrap();
    let caller = kernel.attach_domain("caller");
    let worker = kernel.attach_domain("worker");
    let observer = kernel.attach_domain("observer");
    let work_contract = json!({
        "name": "work", "purpose": "Open and execute a fixture session", "version": 1,
        "messages": [{
            "message_type": "Work", "interaction_mode": "session", "params_schema": {"const": {}},
            "data_schema": {"const": {}}, "result_schema": {"const": 7},
            "example": {"params": {}, "data": {}, "result": 7},
        }],
    });
    let registered = worker.register_handlers(std::slice::from_ref(&work_contract));
    assert_eq!(receipt(&worker, &registered, None).status, Status::Completed);
    let submit_for = |domain: &str, generation, seq, operation| {
        kernel.router().handle_frame_for_instance(
            domain, generation,
            DomainToKernelFrame::Send(OutboundMessage {
                    context: serde_json::Value::Null,
                    session: Some(operation),
                    accepts_stream: false,
                    seq, targets: vec!["worker.work".into()],
                    message_type: "Work".into(), delivery: Some(DeliveryPolicy::Volatile),
                    params: json!({}), data: json!({}),
            }),
        ).unwrap().remove(0)
    };
    let submit = |client: &DomainPipeClient, operation| {
        submit_for(client.domain_id(), client.instance_id(), client.next_seq(), operation)
    };
    let event = |client: &DomainPipeClient, kind: &str| {
        loop {
            let frame = client.recv_frame_timeout(Duration::from_secs(2)).unwrap();
            if let KernelToDomainFrame::Deliver(frame) = frame
                && frame.target == "kernel.events" && frame.data["event_type"] == kind
            {
                return frame.data;
            }
        }
    };
    let subscribe = |client| {
        assert_eq!(call(client, "kernel.events", "SubscribeDomainEvents", json!({})).status, Status::Completed);
    };
    let assert_missing_subscription = || {
        let rejected = submit(&caller, SessionOperation::Open);
        assert_eq!(receipt(&caller, &rejected, None).data.unwrap()["error"], "session_subscription_required");
    };
    subscribe(&caller);
    assert_missing_subscription();
    assert_eq!(call(&caller, "kernel.events", "UnsubscribeDomainEvents", json!({})).status, Status::Completed);
    subscribe(&worker);
    assert_missing_subscription();
    subscribe(&caller);
    subscribe(&observer);

    let missing = call(&caller, "worker.work", "Work", json!({}));
    assert_eq!(missing.data.unwrap()["error"], "handler_interaction_mode_mismatch");
    let unknown = submit(&caller, SessionOperation::Call { session_id: uuid::Uuid::new_v4().to_string() });
    assert_eq!(receipt(&caller, &unknown, None).data.unwrap()["error"], "session_unavailable");

    let mut opened = Vec::new();
    for _ in 0..2 {
        let id = submit(&caller, SessionOperation::Open);
        let session_id = loop {
            if let KernelToDomainFrame::Deliver(delivery) =
                worker.recv_frame_timeout(Duration::from_secs(2)).unwrap()
            {
                if let Some(session) = delivery.session {
                    assert_eq!(delivery.message_id, id);
                    assert!(session.opening);
                    break session.session_id;
                }
            }
        };
        worker.report_receipt(&id, "worker.work", Status::Completed, Some(json!(7)));
        let result = receipt(&caller, &id, None).data.unwrap();
        assert_eq!(result, json!({"session_id": session_id, "result": 7}));
        let received = event(&worker, "SessionCreated");
        assert_eq!(received["object"]["id"], session_id);
        opened.push(session_id);
    }
    assert_ne!(opened[0], opened[1]);
    let denied = call(&worker, "kernel.events", "UnsubscribeDomainEvents", json!({}));
    assert_eq!(denied.data.unwrap()["error"], "domain_has_sessions");
    let pending = submit(&caller, SessionOperation::Call { session_id: opened[0].clone() });
    let close = submit(&caller, SessionOperation::Close { session_id: opened[0].clone() });

    let mut seen = std::collections::HashMap::new();
    while seen.len() < 2 {
        if let KernelToDomainFrame::Receipt(receipt) = caller.recv_frame_timeout(Duration::from_secs(2)).unwrap()
            && receipt.status.is_terminal()
        {
            seen.insert(receipt.message_id, (receipt.status, receipt.data.unwrap()));
        }
    }
    assert_eq!(seen[&pending].0, Status::ExecutionFailed);
    assert_eq!(seen[&pending].1["error"], "session_destroyed");
    assert_eq!(seen[&close], (Status::Completed, json!({"closed": true})));
    assert_eq!(event(&worker, "SessionDestroyed")["object"]["id"], opened[0]);
    assert_eq!(event(&worker, "MessageCancelled")["object"]["id"], pending);

    let duplicate = submit(&caller, SessionOperation::Close { session_id: opened[0].clone() });
    assert_eq!(receipt(&caller, &duplicate, None).data.unwrap(), json!({"closed": false}));
    let other = submit(&caller, SessionOperation::Call { session_id: opened[1].clone() });
    let KernelToDomainFrame::Deliver(delivery) =
        worker.recv_frame_timeout(Duration::from_secs(2)).unwrap() else { panic!("second session should remain open"); };
    assert_eq!(delivery.message_id, other);
    assert!(!delivery.session.unwrap().opening);
    worker.report_receipt(&other, "worker.work", Status::Completed, Some(json!(7)));
    assert_eq!(receipt(&caller, &other, None).data.unwrap(), 7);

    let opening = submit(&caller, SessionOperation::Open);
    let KernelToDomainFrame::Deliver(pending) =
        worker.recv_frame_timeout(Duration::from_secs(2)).unwrap() else { panic!("expected a pending open"); };
    assert_eq!(pending.message_id, opening);
    worker.report_receipt(&opening, "worker.work", Status::Started, None);
    receipt(&caller, &opening, Some(Status::Started));
    let queued = submit(&caller, SessionOperation::Call { session_id: opened[1].clone() });
    let candidate = |domain: &str| {
        let db = rusqlite::Connection::open(&db_path).unwrap();
        let (pipe, inbox) = atelier_kernel::services::outbox::channel(
            std::sync::Arc::new(parking_lot::Mutex::new(db)),
        );
        let generation = kernel.router().attach_candidate_pipe(domain, pipe);
        let handlers = if domain == "worker" { json!([work_contract]) } else { definitions(1) };
        for (seq, target, kind, params) in [
            (1, "kernel.registry", "RegisterHandlers", json!({"handlers": handlers})),
            (2, "kernel.events", "SubscribeDomainEvents", json!({})),
        ] {
            kernel.router().handle_frame_for_instance(
                domain, generation, DomainToKernelFrame::Send(OutboundMessage {
                    context: serde_json::Value::Null,
                    session: None,
                    accepts_stream: false,
                    seq, targets: vec![target.into()], message_type: kind.into(),
                    delivery: Some(DeliveryPolicy::Volatile), params, data: json!({}),
                }),
            ).unwrap();
            loop {
                let frame = inbox.recv_timeout(Duration::from_secs(2)).unwrap();
                inbox.acknowledge().unwrap();
                let KernelToDomainFrame::Receipt(receipt) = frame else {
                    panic!("candidate subscription snapshot is deferred until commit");
                };
                if receipt.status.is_terminal() {
                    assert_eq!(receipt.status, Status::Completed);
                    break;
                }
            }
        }
        (generation, inbox)
    };
    let (new_caller, caller_inbox) = candidate("caller");
    let (new_worker, worker_inbox) = candidate("worker");
    let gate = std::sync::Barrier::new(2);
    thread::scope(|scope| {
        let source = scope.spawn(|| {
            gate.wait();
            kernel.router().commit_candidate("caller", new_caller)
        });
        gate.wait();
        assert!(kernel.router().commit_candidate("worker", new_worker));
        assert!(source.join().unwrap());
    });
    let mut cancelled = std::collections::HashSet::new();
    while cancelled.len() < 2 {
        if let KernelToDomainFrame::Receipt(result) =
            caller.recv_frame_timeout(Duration::from_secs(2)).unwrap()
            && result.status.is_terminal()
        {
            assert_eq!(result.status, Status::ExecutionFailed);
            assert_eq!(result.data.unwrap()["cause"], "generation_replaced");
            assert!(cancelled.insert(result.message_id));
        }
    }
    assert_eq!(cancelled, [opening.clone(), queued.clone()].into());
    let mut destroyed = false;
    let mut cancelled_events = std::collections::HashSet::new();
    while !destroyed || cancelled_events.len() < 2 {
        match worker.recv_frame_timeout(Duration::from_secs(2)).unwrap() {
            KernelToDomainFrame::Deliver(fact) if fact.data["event_type"] == "SessionDestroyed" => {
                assert_eq!(fact.data["object"]["id"], opened[1]);
                assert!(!destroyed);
                destroyed = true;
            }
            KernelToDomainFrame::Deliver(fact) if fact.data["event_type"] == "MessageCancelled" => {
                assert!(cancelled_events.insert(fact.data["object"]["id"].as_str().unwrap().to_owned()));
            }
            KernelToDomainFrame::Deliver(delivery) if delivery.session.is_some() => assert_ne!(delivery.message_id, queued),
            _ => {}
        }
    }
    assert_eq!(cancelled_events, cancelled);
    assert!(worker.drain_frames().iter().all(|frame| match frame {
        KernelToDomainFrame::Deliver(delivery) if delivery.session.is_some() => delivery.message_id != queued,
        KernelToDomainFrame::Deliver(fact) => fact.data["kind"] != "change",
        _ => true,
    }));
    for inbox in [&caller_inbox, &worker_inbox] {
        let KernelToDomainFrame::Deliver(snapshot) = inbox.recv_timeout(Duration::from_secs(2)).unwrap()
        else { panic!("expected a snapshot for the newly installed generation"); };
        inbox.acknowledge().unwrap();
        assert_eq!(snapshot.data["kind"], "snapshot_complete");
    }
    assert!(observer.drain_frames().iter().all(|frame| !matches!(
        frame, KernelToDomainFrame::Deliver(event) if event.data["kind"] == "change"
    )));

    let next_delivery = || loop {
        let frame = worker_inbox.recv_timeout(Duration::from_secs(2)).unwrap();
        worker_inbox.acknowledge().unwrap();
        if let KernelToDomainFrame::Deliver(delivery) = frame && delivery.session.is_some() {
            break delivery;
        }
    };
    let next_terminal = || loop {
        let frame = caller_inbox.recv_timeout(Duration::from_secs(2)).unwrap();
        caller_inbox.acknowledge().unwrap();
        if let KernelToDomainFrame::Receipt(receipt) = frame && receipt.status.is_terminal() {
            break receipt;
        }
    };
    let complete = |id| {
        kernel.router().handle_frame_for_instance(
            "worker", new_worker, DomainToKernelFrame::Receipt(atelier_kernel::core::protocol::InboundReceipt {
                message_id: id, target: "worker.work".into(), status: Status::Completed, data: Some(json!(7)),
            }),
        );
    };
    let replacement = submit_for("caller", new_caller, 3, SessionOperation::Open);
    let delivery = next_delivery();
    assert_eq!(delivery.message_id, replacement);
    let replacement_session = delivery.session.unwrap().session_id;
    assert!(!opened.contains(&replacement_session));
    complete(replacement.clone());
    let opened_result = next_terminal();
    assert_eq!(opened_result.message_id, replacement);
    assert_eq!(opened_result.data.unwrap()["session_id"], replacement_session);

    let stale_close = submit(&caller, SessionOperation::Close { session_id: opened[1].clone() });
    assert_eq!(receipt(&caller, &stale_close, None).data.unwrap(), json!({"closed": false}));
    worker.report_receipt(&opening, "worker.work", Status::Completed, Some(json!(7)));
    assert!(caller.drain_frames().iter().all(|frame| !matches!(
        frame, KernelToDomainFrame::Receipt(result) if result.message_id == opening
    )));
    let id = submit_for("caller", new_caller, 4, SessionOperation::Call { session_id: replacement_session });
    assert_eq!(next_delivery().message_id, id);
    complete(id.clone());
    let result = next_terminal();
    assert_eq!(result.message_id, id);
    assert_eq!(result.data.unwrap(), 7);
}

#[test]
fn stream_increments_are_consumed_before_the_durable_terminal_receipt() {
    use atelier_kernel::core::protocol::{StreamChunk, StreamPosition};
    use atelier_kernel::{DomainToKernelFrame, OutboundMessage};

    let kernel = AtelierKernel::new_in_memory().unwrap();
    let caller = kernel.attach_domain("caller");
    let producer = kernel.attach_domain("producer");
    let id = producer.register_handlers(&[json!({
        "name": "values",
        "purpose": "Generate ordered fixture values",
        "version": 1,
        "messages": [{
            "message_type": "Values",
            "params_schema": {"const": {}},
            "data_schema": {"const": {}},
            "result_mode": "stream",
            "chunk_schema": {"type": "integer"},
            "result_schema": {"type": "integer"},
            "example": {"params": {}, "data": {}, "chunk": 7, "result": 2}
        }, {
            "message_type": "Ping",
            "params_schema": {"const": {}},
            "data_schema": {"const": {}},
            "result_schema": {"const": "pong"},
            "example": {"params": {}, "data": {}, "result": "pong"}
        }]
    })]);
    assert_eq!(receipt(&producer, &id, None).status, Status::Completed);
    let directory = kernel.router().query_handlers(&json!({
        "target": "producer.values", "view": "directory",
    })).unwrap();
    assert_eq!(directory["handlers"][0]["streaming_message_types"], json!(["Values"]));

    let incompatible = call(&caller, "producer.values", "Values", json!({}));
    assert_eq!(incompatible.status, Status::ContractInvalid);
    assert_eq!(incompatible.data.unwrap()["error"], "stream_consumer_required");

    let route_frame = |client: &DomainPipeClient, frame| {
        kernel.router().handle_frame_for_instance(client.domain_id(), client.instance_id(), frame)
    };
    let open = |delivery| {
        let seq = caller.next_seq();
        let id = route_frame(&caller, DomainToKernelFrame::Send(OutboundMessage {
            context: serde_json::Value::Null,
            session: None,
            accepts_stream: true,
            seq,
            targets: vec!["producer.values".into()],
            message_type: "Values".into(),
            delivery,
            params: json!({}),
            data: json!({}),
        }))
        .unwrap()
        .remove(0);
        (seq, id)
    };
    let (seq, id) = open(None);
    let read = |client: &DomainPipeClient| client.recv_frame_timeout(Duration::from_secs(2));
    let KernelToDomainFrame::Deliver(delivery) = read(&producer).unwrap() else {
        panic!("streaming call should arrive as a stream delivery");
    };
    assert_eq!(delivery.message_id, id);
    assert_eq!(delivery.result_mode, atelier_kernel::core::protocol::ResultMode::Stream);
    assert_eq!(receipt(&caller, &id, Some(Status::Sent)).seq, seq);
    for status in [Status::Received, Status::Started] {
        producer.report_receipt(&id, "producer.values", status, None);
        assert_eq!(receipt(&caller, &id, Some(status)).status, status);
    }

    for (index, value) in [7, 9].into_iter().enumerate() {
        let position = StreamPosition { message_id: id.clone(), index: index as u64 };
        route_frame(&producer, DomainToKernelFrame::StreamChunk(StreamChunk {
            position: position.clone(),
            data: json!(value),
        }));
        let KernelToDomainFrame::StreamChunk(result) = read(&caller).unwrap() else {
            panic!("expected one increment");
        };
        assert_eq!(result.seq, seq);
        assert_eq!(result.chunk.position.message_id, id);
        assert_eq!(result.chunk.position.index, position.index);
        assert_eq!(result.chunk.data, value);
        assert!(producer.drain_frames().is_empty());

        if index == 0 {
            let ping = caller.send_one(vec!["producer.values".into()], "Ping", json!({}), json!({}));
            let KernelToDomainFrame::Deliver(ordinary) = read(&producer).unwrap() else {
                panic!("ordinary work should reach a producer while a stream awaits credit");
            };
            assert_eq!(ordinary.message_id, ping);
            producer.report_receipt(&ping, "producer.values", Status::Completed, Some(json!("pong")));
            assert_eq!(receipt(&caller, &ping, None).data.unwrap(), "pong");
        }

        route_frame(&caller, DomainToKernelFrame::StreamCredit(position.clone()));
        let KernelToDomainFrame::StreamCredit(credit) = read(&producer).unwrap() else {
            panic!("expected credit after consumption");
        };
        assert_eq!(credit.message_id, id);
        assert_eq!(credit.index, position.index);
    }
    producer.report_receipt(&id, "producer.values", Status::Completed, Some(json!(2)));
    let completed = receipt(&caller, &id, None);
    assert_eq!(completed.status, Status::Completed);
    assert_eq!(completed.data, Some(json!(2)));
    assert_eq!(kernel.ledger().get_persisted_record(&id).unwrap().data, Some(json!(2)));
    assert!(caller.drain_frames().is_empty());

    let (_, premature) = open(None);
    assert!(matches!(read(&producer).unwrap(), KernelToDomainFrame::Deliver(message) if message.message_id == premature));
    producer.report_receipt(&premature, "producer.values", Status::Started, None);
    let position = StreamPosition { message_id: premature.clone(), index: 0 };
    route_frame(&producer, DomainToKernelFrame::StreamChunk(StreamChunk {
        position: position.clone(),
        data: json!(7),
    }));
    producer.report_receipt(&premature, "producer.values", Status::Completed, Some(json!(2)));
    let failed = receipt(&caller, &premature, None);
    assert_eq!(failed.status, Status::ExecutionFailed);
    assert_eq!(failed.data.unwrap()["error"], "stream_completed_before_consumption");
    route_frame(&caller, DomainToKernelFrame::StreamCredit(position));
    assert!(producer.drain_frames().is_empty());

    let (seq, queued) = open(Some(atelier_kernel::DeliveryPolicy::Volatile));
    route_frame(&caller, DomainToKernelFrame::CancelInvocation { seq });
    let cancelled = receipt(&caller, &queued, None);
    assert_eq!(cancelled.status, Status::ExecutionFailed);
    assert_eq!(cancelled.data.unwrap()["error"], "invocation_cancelled");

    let cancellation = |id: &str, expected_cause: &str| {
        let KernelToDomainFrame::CancelInvocation { message_id, cause } = read(&producer).unwrap() else {
            panic!("expected native control for an unsubscribed stream producer");
        };
        assert_eq!(message_id, id);
        assert_eq!(cause, expected_cause);
    };
    cancellation(&queued, "invocation_cancelled");

    let (_, interrupted) = open(None);
    assert!(matches!(read(&producer).unwrap(), KernelToDomainFrame::Deliver(message) if message.result_mode == atelier_kernel::core::protocol::ResultMode::Stream));
    producer.report_receipt(&interrupted, "producer.values", Status::Started, None);
    route_frame(&producer, DomainToKernelFrame::StreamChunk(StreamChunk {
        position: StreamPosition { message_id: interrupted.clone(), index: 0 },
        data: json!(7),
    }));
    assert!(caller.drain_frames().into_iter().any(|frame| {
        matches!(frame, KernelToDomainFrame::StreamChunk(chunk) if chunk.chunk.position.message_id == interrupted)
    }));
    assert!(kernel.router().mark_domain_faulted_for_instance(
        "caller", Some(caller.instance_id()), "fixture caller exited",
    ));
    let failure = kernel.ledger().get_persisted_record(&interrupted).unwrap();
    assert_eq!(failure.status, Status::ExecutionFailed);
    assert_eq!(failure.data.unwrap()["error"], "stream_source_disconnected");
    producer.report_receipt(&interrupted, "producer.values", Status::Completed, Some(json!(1)));
    let after_late_result = kernel.ledger().get_persisted_record(&interrupted).unwrap();
    assert_eq!(after_late_result.status, Status::ExecutionFailed);
    assert_eq!(after_late_result.data.unwrap()["error"], "stream_source_disconnected");
    cancellation(&interrupted, "stream_source_disconnected");
}

fn discovery_definitions(version: u64) -> Value {
    let mut handlers = definitions(version);
    let input = &mut handlers[0]["messages"][0]["data_schema"];
    input["oneOf"] = json!([{"required":["action"]},{"not":{"required":["action"]}}]);
    input["if"] = json!({"required":["action"]});
    input["then"] = json!({"minProperties":2});
    handlers.as_array_mut().unwrap().push(json!({
        "name": "discover", "purpose": "Forward discovery through the actual SDK", "version": 1,
        "messages": [{
            "message_type": "Discover", "params_schema": {"const": {}}, "data_schema": {"type": "object"},
            "result_schema": {"type": "object"}, "example": {"params": {}, "data": {}, "result": {}},
        }]
    }));
    handlers
}

fn conformance(sdk: Sdk) {
    let dir: PathBuf =
        std::env::temp_dir().join(format!("strict-contract-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(&dir).unwrap();
    let k = AtelierKernel::open_with_db_and_root(dir.join("test.db"), dir.join("files")).unwrap();
    let client = k.attach_domain("caller");
    let legacy = k.attach_domain("legacy");
    let legacy_receipt = k.attach_domain("legacy_raw");
    for (sender, handlers) in [
        (&legacy, json!(["run"])),
        (
            &legacy_receipt,
            json!([{"name":"run","description":"legacy"}]),
        ),
    ] {
        let id = sender.send_one(
            vec!["kernel.registry".into()],
            "RegisterHandlers",
            json!({"handlers": handlers}),
            json!({}),
        );
        let rejection = receipt(sender, &id, None);
        assert_eq!(rejection.status, Status::ContractInvalid);
        assert_eq!(
            rejection.data.unwrap()["error"],
            "handler_contract_required"
        );
        assert!(k.router().active_routes().is_empty());
    }

    let mut bad = discovery_definitions(1);
    bad[1]["messages"][0]["data_schema"] = json!({"type": "broken"});
    k.supervisor()
        .spawn_process_domain(spec(sdk, &dir, "startup_rejected", bad.clone(), false))
        .unwrap();
    wait(|| k.supervisor().get_pid("fixture").is_none());
    assert!(!dir.join("startup_rejected.started").exists());
    assert!(k.router().active_routes().is_empty());
    assert!(k.observer().snapshot().iter().any(|e| {
        e.source_domain == "fixture"
            && e.message_type == "RegisterHandlers"
            && e.status == Status::ContractInvalid
            && e.details.as_ref().unwrap()["error"] == "invalid_handler_schema"
    }));

    k.supervisor()
        .spawn_process_domain(spec(sdk, &dir, "old", discovery_definitions(1), false))
        .unwrap();
    wait(|| dir.join("old.started").exists()
        && k.router().active_routes().iter().any(|route| route == "fixture.exercise"));
    let get = || {
        k.router()
            .query_handlers(&json!({"target": "fixture.exercise"}))
            .unwrap()["handlers"][0]
            .clone()
    };
    let old = get();
    assert_eq!(old["contract"], discovery_definitions(1)[0]);
    let directory = json!({"scope":"all","view":"directory","handler":"exercise","message_type":"Exercise"});
    let discover = |params| {
        let result = call(&client, "fixture.discover", "Discover", params);
        assert_eq!(result.status, Status::Completed, "{sdk:?}: {result:?}");
        result.data.unwrap()
    };
    let old_directory = discover(directory.clone());
    assert_eq!(old_directory, k.router().query_handlers(&directory).unwrap());
    assert_eq!(old_directory["handlers"][0]["version"], 1);
    assert_eq!(old_directory["handlers"][0]["instance_id"], old["instance_id"]);
    assert!(old_directory["handlers"][0].get("contract").is_none());
    assert_eq!(discover(json!({})), k.router().query_handlers(&json!({})).unwrap());
    let native_directory = discover(json!({"scope":"builtin","view":"directory"}));
    let builtin = |target: &str| {
        native_directory["handlers"].as_array().unwrap().iter()
            .find(|row| row["target"] == target).unwrap()
    };
    assert_eq!(builtin("kernel.logger")["frame_types"], json!(["log"]));
    assert_eq!(builtin("kernel.telemetry")["caller_defined_message_types"], true);
    assert_eq!(builtin("kernel.notify")["caller_defined_message_types"], true);
    let events = discover(json!({"scope":"builtin","target":"kernel.events","message_type":"DomainEvent"}));
    let event = events["handlers"][0]["contract"]["messages"].as_array().unwrap().iter()
        .find(|message| message["message_type"] == "DomainEvent").unwrap();
    assert_eq!(event["protocol"], "kernel_to_domain_event");
    assert_eq!(discover(json!({"scope":"builtin","target":"kernel.storage","message_type":"StorageQuery"})),
        atelier_kernel::handler_discovery::query_builtin_handlers(&json!({"target":"kernel.storage","message_type":"StorageQuery"})).unwrap());
    assert_eq!(discover(json!({"view":"wrong"})),json!({"status":"contract_invalid","error":"invalid_handler_view"}));
    assert_eq!(discover(json!({"target":"fixture.missing"}))["count"], 0);
    let dynamic = discover(json!({"target":"fixture.scalar","view":"directory"}));
    assert_eq!(dynamic["handlers"][0]["caller_defined_message_types"], true);
    assert_eq!(call(&client, "fixture.scalar", "CallerSelected", json!(false)).data, Some(json!(false)));
    assert_eq!(call(&client, "fixture.scalar", "CallerSelected", json!(true)).status, Status::ContractInvalid);
    assert_eq!(call(&client, "fixture.scalar", "Scalar", json!(true)).data, Some(json!(true)));
    assert_eq!(
        call(&client, "fixture.read", "Read", json!({}))
            .data
            .unwrap(),
        json!({"calls": 0})
    );

    let batch = client.send(
        vec!["fixture.exercise".into(), "fixture.read".into()],
        "Exercise",
        json!({}),
        json!({"value": 4}),
    );
    let mut outcomes = std::collections::HashMap::new();
    while outcomes.len() < batch.len() {
        let frame = client.recv_frame_timeout(Duration::from_secs(5)).unwrap();
        if let KernelToDomainFrame::Receipt(r) = frame
            && r.status.is_terminal()
            && batch.contains(&r.message_id)
        {
            outcomes.insert(r.message_id.clone(), r);
        }
    }
    let rejected = &outcomes[&batch[1]];
    let accepted = &outcomes[&batch[0]];
    assert_eq!(rejected.status, Status::ContractInvalid);
    assert_eq!(accepted.status, Status::Completed);
    assert_eq!(rejected.logical_id, accepted.logical_id);
    assert_ne!(rejected.message_id, accepted.message_id);
    assert_eq!(accepted.data.as_ref().unwrap(), &json!({"value": 4}));

    let id = client.send_one(
        vec!["fixture.exercise".into()],
        "Exercise",
        json!({"secret": "fixture secret"}),
        json!({"value": 4}),
    );
    let bad_params = receipt(&client, &id, None);
    assert_eq!(bad_params.status, Status::ContractInvalid);
    assert_eq!(bad_params.data.as_ref().unwrap()["field"], "params");
    assert!(
        !bad_params
            .data
            .unwrap()
            .to_string()
            .contains("fixture secret")
    );
    let bad_input = call(
        &client,
        "fixture.exercise",
        "Exercise",
        json!({"value": "fixture secret"}),
    );
    assert_eq!(bad_input.status, Status::ContractInvalid);
    assert_eq!(bad_input.data.as_ref().unwrap()["field"], "data");
    assert!(
        !bad_input
            .data
            .unwrap()
            .to_string()
            .contains("fixture secret")
    );
    let not_empty = call(&client, "fixture.read", "Read", json!({"extra": 1}));
    assert_eq!(not_empty.status, Status::ContractInvalid);
    assert_eq!(
        call(&client, "fixture.read", "Read", json!({}))
            .data
            .unwrap(),
        json!({"calls": 1})
    );

    let bad_result = call(
        &client,
        "fixture.bridge",
        "Bridge",
        json!({"value": 4, "action": "bad_result"}),
    );
    let result = bad_result.data.unwrap();
    assert_eq!(result["status"], "response_contract_invalid");
    assert_eq!(result["version"], 1);
    assert_eq!(result["result"]["execution"], "handler_reported_success");
    assert_eq!(result["result"]["field"], "result");
    assert!(!result.to_string().contains("fixture secret"));
    let failure = call(
        &client,
        "fixture.bridge",
        "Bridge",
        json!({"value": 4, "action": "fail"}),
    )
    .data
    .unwrap();
    assert_eq!(
        failure,
        json!({"status":"execution_failed","result":{"code":"fixture_failed"},"version":1})
    );
    assert_eq!(
        call(&client, "fixture.read", "Read", json!({}))
            .data
            .unwrap(),
        json!({"calls": 3})
    );
    for scalar in [Value::Null, json!(false)] {
        let result = call(
            &client,
            "fixture.bridge",
            "Bridge",
            json!({"scalar": scalar}),
        )
        .data
        .unwrap();
        assert_eq!(
            result,
            json!({"status": "completed", "result": scalar, "version": 1})
        );
    }

    for (tag, code) in [
        ("bad_schema", "invalid_handler_schema"),
        ("bad_example", "invalid_handler_example"),
        ("duplicate", "duplicate_handler"),
        ("duplicate_type", "duplicate_handler_message_type"),
        ("invalid_name", "invalid_handler_name"),
        ("batch_limit", "handler_contract_limit"),
        ("remote", "unsupported_handler_schema"),
        ("recursive", "unsupported_handler_schema"),
    ] {
        let mut definitions = if tag == "bad_schema" {
            bad.clone()
        } else {
            discovery_definitions(2)
        };
        match tag {
            "bad_example" => {
                definitions[1]["messages"][0]["example"]["params"] = json!({"invalid": true})
            }
            "duplicate" => definitions[1]["name"] = json!("exercise"),
            "invalid_name" => definitions[1]["name"] = json!("bad.name"),
            "batch_limit" => definitions = json!(vec![definitions[1].clone(); 129]),
            "duplicate_type" => {
                let message = definitions[1]["messages"][0].clone();
                definitions[1]["messages"]
                    .as_array_mut()
                    .unwrap()
                    .push(message);
            }
            "remote" => {
                definitions[1]["messages"][0]["data_schema"] =
                    json!({"$ref": "https://schema.invalid/example"})
            }
            "recursive" => {
                definitions[1]["messages"][0]["data_schema"] =
                    json!({"$ref": "#/$defs/loop", "$defs": {"loop": {"$ref": "#/$defs/loop"}}})
            }
            _ => {}
        }
        let candidate = spec(sdk, &dir, tag, definitions, false);
        let error = k
            .supervisor()
            .update_process_domain("fixture", Some(candidate), None, Duration::from_secs(3))
            .unwrap_err();
        assert!(error.to_string().contains(code), "{sdk:?} {tag}: {error}");
        assert!(!dir.join(format!("{tag}.started")).exists());
        assert_eq!(get(), old, "{sdk:?} {tag}");
        assert_eq!(discover(directory.clone()), old_directory, "{sdk:?} {tag}");
    }

    let holding = client.send_one(
        vec!["fixture.exercise".into()],
        "Exercise",
        json!({}),
        json!({"value": 5, "action": "hold"}),
    );
    receipt(&client, &holding, Some(Status::Started));
    thread::scope(|scope| {
        let candidate = spec(sdk, &dir, "new", discovery_definitions(2), true);
        let pending = scope.spawn(|| {
            k.supervisor().update_process_domain(
                "fixture",
                Some(candidate),
                None,
                Duration::from_secs(5),
            )
        });
        wait(|| dir.join("new.started").exists());
        assert_eq!(get(), old);
        let mut with_inactive = directory.clone();
        with_inactive["include_inactive"] = json!(true);
        assert_eq!(discover(with_inactive), old_directory);
        assert_eq!(
            call(&client, "fixture.exercise", "Exercise", json!({"value": 6})).status,
            Status::Completed
        );
        std::fs::write(dir.join("new.release"), "").unwrap();
        wait(|| get()["contract"]["version"] == 2);
        std::fs::write(dir.join("old.reply"), "").unwrap();
        let old_result = receipt(&client, &holding, None);
        assert_eq!(old_result.status, Status::Completed, "{old_result:?}");
        assert_eq!(old_result.data.unwrap(), json!({"value": 5}));
        let updated = pending.join().unwrap().unwrap();
        assert_eq!(get()["instance_id"], updated.instance_id);
        let visible = discover(directory.clone());
        assert_eq!(visible["handlers"][0]["version"], 2);
        assert_eq!(visible["handlers"][0]["instance_id"], updated.instance_id);
    });
    assert_eq!(
        call(&client, "fixture.exercise", "Exercise", json!({"value": 4})).status,
        Status::ContractInvalid
    );
    assert_eq!(
        call(
            &client,
            "fixture.bridge",
            "Bridge",
            json!({"text": "updated"})
        )
        .data
        .unwrap(),
        json!({"status": "completed", "result": {"text": "updated"}, "version": 2})
    );
    drop(legacy);
    drop(legacy_receipt);
    drop(client);
    drop(k);
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn registration_byte_budget_is_inclusive_and_atomic() {
    const LIMIT: usize = 1024 * 1024;
    let dir = std::env::temp_dir().join(format!("contract-budget-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(&dir).unwrap();
    let k = AtelierKernel::open_with_db_and_root(dir.join("test.db"), dir.join("files")).unwrap();
    let single = k.attach_domain("single");
    let split = k.attach_domain("split");

    let mut batch = definitions(1);
    let initial_bytes = serde_json::to_vec(&batch).unwrap().len();
    let purpose = batch[0]["purpose"].as_str().unwrap().to_owned();
    batch[0]["purpose"] = json!(purpose + &"x".repeat(LIMIT - initial_bytes));
    assert_eq!(serde_json::to_vec(&batch).unwrap().len(), LIMIT);
    let register = |client: &DomainPipeClient, handlers: Value| {
        let id = client.send_one(
            vec!["kernel.registry".into()],
            "RegisterHandlers",
            json!({"handlers": handlers}),
            json!({}),
        );
        receipt(client, &id, None)
    };

    assert_eq!(register(&single, batch.clone()).status, Status::Completed);
    let single_routes = k.router().active_routes();
    assert_eq!(single_routes.len(), 4);
    let mut too_large = batch.clone();
    let purpose = too_large[0]["purpose"].as_str().unwrap().to_owned();
    too_large[0]["purpose"] = json!(purpose + "x");
    too_large[0]["name"] = json!("oversize");
    assert_eq!(serde_json::to_vec(&too_large).unwrap().len(), LIMIT + 1);
    let rejected = register(&single, too_large);
    assert_eq!(rejected.status, Status::ContractInvalid);
    assert_eq!(rejected.data.unwrap()["error"], "handler_contract_limit");
    assert_eq!(k.router().active_routes(), single_routes);

    let entries = batch.as_array().unwrap();
    assert_eq!(register(&split, json!(&entries[..1])).status, Status::Completed);
    assert_eq!(register(&split, json!(&entries[1..])).status, Status::Completed);
    let both_routes = k.router().active_routes();
    assert_eq!(both_routes.len(), 8);
    let mut extra = entries[1].clone();
    extra["name"] = json!("extra");
    let rejected = register(&split, json!([extra]));
    assert_eq!(rejected.status, Status::ContractInvalid);
    assert_eq!(rejected.data.unwrap()["error"], "handler_contract_limit");
    assert_eq!(k.router().active_routes(), both_routes);

    let mut oversized_schema = entries[1].clone();
    oversized_schema["name"] = json!("schema_limit");
    oversized_schema["messages"][0]["data_schema"]["description"] =
        json!("x".repeat(16 * 1024));
    let rejected = register(&split, json!([oversized_schema]));
    assert_eq!(rejected.status, Status::ContractInvalid);
    assert_eq!(rejected.data.unwrap()["error"], "unsupported_handler_schema");
    assert_eq!(k.router().active_routes(), both_routes);

    drop(split);
    drop(single);
    drop(k);
    std::fs::remove_dir_all(dir).unwrap();
}


#[test]
fn near_limit_contracts_roll_over_through_hosted_ipc() {
    const TARGET: usize = 1024 * 1024 - 1024;
    let batch = |version| {
        let mut handlers = definitions(version);
        let mut extra = handlers[0].clone();
        let base = serde_json::to_vec(&handlers).unwrap().len();
        let count = 96;
        extra["name"] = json!("fixture_000");
        let per_handler = serde_json::to_vec(&extra).unwrap().len() + 1;
        let padding = "x".repeat((TARGET - base - per_handler * count) / count - 17);
        extra["messages"][0]["data_schema"]["description"] = json!(padding);
        for i in 0..count {
            extra["name"] = json!(format!("fixture_{i:03}"));
            handlers.as_array_mut().unwrap().push(extra.clone());
        }
        let bytes = serde_json::to_vec(&handlers).unwrap().len();
        assert!((TARGET - count..=TARGET).contains(&bytes), "bytes={bytes}");
        (handlers, bytes)
    };

    let dir = std::env::temp_dir().join(format!("contract-rollover-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(&dir).unwrap();
    let k = AtelierKernel::open_with_db_and_root(dir.join("test.db"), dir.join("files")).unwrap();
    let caller = k.attach_domain("caller");
    let (old, old_bytes) = batch(1);
    let (new, new_bytes) = batch(2);
    let active = || {
        k.router()
            .query_handlers(&json!({"target": "fixture.exercise"}))
            .unwrap()["handlers"][0]["contract"]["version"]
            .as_u64()
    };
    let start = Instant::now();
    k.supervisor()
        .spawn_process_domain(spec(Sdk::Python, &dir, "old", old, false))
        .unwrap();
    wait(|| dir.join("old.started").exists() && active() == Some(1));
    let initial = start.elapsed();
    let candidate = spec(Sdk::Python, &dir, "new", new, true);
    let update = Instant::now();
    let overlap = thread::scope(|scope| {
        let pending = scope.spawn(|| {
            k.supervisor().update_process_domain(
                "fixture",
                Some(candidate),
                None,
                Duration::from_secs(15),
            )
        });
        wait(|| dir.join("new.started").exists());
        let overlap = update.elapsed();
        assert_eq!(active(), Some(1));
        assert_eq!(
            call(&caller, "fixture.exercise", "Exercise", json!({"value": 6})).status,
            Status::Completed
        );
        std::fs::write(dir.join("new.release"), "").unwrap();
        pending.join().unwrap().unwrap();
        overlap
    });
    assert_eq!(active(), Some(2));
    assert_eq!(
        call(&caller, "fixture.exercise", "Exercise", json!({"text": "new"})).status,
        Status::Completed
    );
    eprintln!(
        "hosted bytes old={old_bytes} new={new_bytes}; initial={initial:?}; candidate_ready={overlap:?}; rollover={:?}",
        update.elapsed()
    );
    drop(caller);
    drop(k);
    std::fs::remove_dir_all(dir).unwrap();
}


#[test]
#[ignore = "requires built Rust SDK example and Python/Node runtimes; invoked by Rust SDK CI"]
fn strict_contracts_across_three_sdk_processes() {
    for sdk in [Sdk::Python, Sdk::Node, Sdk::Rust] {
        conformance(sdk);
    }
}

#[test]
#[ignore = "requires built Rust SDK example and Python/Node runtimes; invoked by Rust SDK CI"]
fn sdk_stream_consumption_and_terminal_results() {
    if relay_wire_fixture() { return; }
    let handlers = json!([
        {"name": "stream_values", "purpose": "Stream fixture values", "version": 1, "messages": [{
            "message_type": "Values", "params_schema": {"const": {}},
            "data_schema": {"enum": ["pair", "empty", "fail", "oversize", "abort"]},
            "result_mode": "stream", "chunk_schema": {"type": ["integer", "string"]},
            "result_schema": {"type": "integer"},
            "example": {"params": {}, "data": "pair", "chunk": 7, "result": 2}
        }]},
        {"name": "stream_probe", "purpose": "Read the producer's progress", "version": 1, "messages": [{
            "message_type": "Probe", "params_schema": {"const": {}}, "data_schema": {"const": {}},
            "result_schema": {"type": "integer"},
            "example": {"params": {}, "data": {}, "result": 1}
        }]},
        {"name": "stream_bridge", "purpose": "Consume a fixture stream", "version": 1, "messages": [{
            "message_type": "Consume", "params_schema": {"const": {}},
            "data_schema": {"enum": ["pair", "empty", "fail", "oversize", "abort"]}, "result_schema": {"type": "object"},
            "example": {"params": {}, "data": "pair", "result": {"status": "completed"}}
        }]}
    ]);
    for sdk in [Sdk::Python, Sdk::Node, Sdk::Rust] {
        let dir = tempfile::tempdir().unwrap();
        let kernel = AtelierKernel::open_with_db_and_root(
            dir.path().join("test.db"), dir.path().join("files"),
        ).unwrap();
        let target = "fixture.stream_bridge";
        kernel.supervisor()
            .spawn_process_domain(traced_spec(
                spec(sdk, dir.path(), "stream", handlers.clone(), false),
                "sdk_stream_consumption_and_terminal_results", dir.path(),
            ))
            .unwrap();
        wait(|| kernel.router().active_routes().iter().any(|route| route == target));
        let client = kernel.attach_domain("caller");
        for (input, expected) in [
            ("pair", json!({"values": [[7, 1], [9, 2]], "status": "completed", "terminal": 2})),
            ("empty", json!({"values": [], "status": "completed", "terminal": 0})),
            ("fail", json!({"values": [[7, 1]], "status": "execution_failed",
                "terminal": {"error": "fixture_interrupted"}})),
        ] {
            let result = call(&client, target, "Consume", json!(input));
            assert_eq!(result.status, Status::Completed, "{sdk:?} {input}: {result:?}");
            assert_eq!(result.data, Some(expected), "{sdk:?} {input}");
        }
        let abandoned = call(&client, target, "Consume", json!("abort"));
        assert_eq!(abandoned.data, Some(json!({"status": "abandoned"})), "{sdk:?}");
        let large_id = client.send_one(vec![target.into()], "Consume", json!({}), json!("oversize"));
        let oversized = receipt_with_timeout(&client, &large_id, None, Duration::from_secs(60));
        assert_eq!(oversized.status, Status::Completed, "{sdk:?} {oversized:?}");
        let outcome = oversized.data.unwrap();
        assert_eq!(outcome["status"], "completed");
        assert_eq!(outcome["terminal"], 2);
        assert_eq!(outcome["values"][0][0].as_str().unwrap(), "x".repeat(16 * 1024 * 1024));
        assert_eq!(outcome["values"][0][1], 0);
        assert_eq!(outcome["values"][1], json!([7,1]));
        assert_eq!(outcome["values"][2], json!([9,2]));

        let next = call(&client, target, "Consume", json!("pair"));
        assert_eq!(next.status, Status::Completed, "{sdk:?}: {next:?}");
        assert_eq!(next.data, Some(json!({
            "values": [[7, 1], [9, 2]], "status": "completed", "terminal": 2,
        })), "{sdk:?}");
        assert_business_wire(dir.path(), &[("Values", None, true), ("Probe", None, false)]);
    }
}

fn session_contracts() -> Value {
    json!([
        {"name": "session_work", "purpose": "Own a fixture session resource", "version": 1, "messages": [{
            "message_type": "SessionWork", "interaction_mode": "session",
            "params_schema": {"const": {}}, "data_schema": {"type": "object"}, "result_schema": {"const": 7},
            "example": {"params": {}, "data": {}, "result": 7}
        }, {
            "message_type": "SessionValues", "interaction_mode": "session", "result_mode": "stream",
            "params_schema": {"const": {}}, "data_schema": {"enum": ["keep", "cancel", "abandon"]},
            "chunk_schema": {"type": "integer"}, "result_schema": {"const": 7},
            "example": {"params": {}, "data": "keep", "chunk": 7, "result": 7}
        }]},
        {"name": "session_bridge", "purpose": "Exercise the public streaming session APIs", "version": 1, "messages": [{
            "message_type": "Run", "params_schema": {"const": {}}, "data_schema": {"const": {}},
            "result_schema": {"type": "object"},
            "example": {"params": {}, "data": {}, "result": {}}
        }]},
    ])
}

#[test]
#[ignore = "requires built Rust SDK example and Python/Node runtimes"]
fn sdk_sessions_cancel_running_stream_and_release_resources() {
    if relay_wire_fixture() { return; }
    let contracts = session_contracts();
    let expected = json!({
        "cancelled": "session_destroyed", "values": [7, 9], "other": 7,
        "distinct": true, "released": true, "idempotent": true, "abandoned": true,
    });
    for sdk in [Sdk::Python, Sdk::Node, Sdk::Rust] {
        let dir = tempfile::tempdir().unwrap();
        let kernel = AtelierKernel::open_with_db_and_root(
            dir.path().join("test.db"), dir.path().join("files"),
        ).unwrap();
        kernel.supervisor()
            .spawn_process_domain(traced_spec(
                spec(sdk, dir.path(), "session", contracts.clone(), false),
                "sdk_sessions_cancel_running_stream_and_release_resources", dir.path(),
            ))
            .unwrap();
        wait(|| dir.path().join("session.started").exists()
            && kernel.router().active_routes().iter().any(|route| route == "fixture.session_bridge"));
        let caller = kernel.attach_domain("caller");
        let receipt = call(&caller, "fixture.session_bridge", "Run", json!({}));
        assert_eq!(receipt.status, Status::Completed, "{sdk:?}: {receipt:?}");
        assert_eq!(receipt.data, Some(expected.clone()), "{sdk:?}");
        assert_business_wire(dir.path(), &[
            ("SessionWork", Some("open"), false),
            ("SessionWork", Some("call"), false),
            ("SessionValues", Some("call"), true),
        ]);
    }
}

#[test]
fn session_cutover_seals_old_work_and_preserves_ordinary_drain() {
    use atelier_kernel::core::protocol::{SessionOperation};
    use atelier_kernel::{DomainToKernelFrame, OutboundMessage};

    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let kernel = AtelierKernel::open_with_db_and_root(root.join("test.db"), root.join("files")).unwrap();
    let mut handlers = definitions(1);
    handlers.as_array_mut().unwrap().extend(session_contracts().as_array().unwrap().iter().cloned());
    kernel.supervisor().spawn_process_domain(spec(Sdk::Python, root, "old", handlers.clone(), false)).unwrap();
    wait(|| kernel.router().active_routes().iter().any(|route| route == "fixture.session_work"));
    let client = kernel.attach_domain("caller");
    assert_eq!(call(&client, "kernel.events", "SubscribeDomainEvents", json!({})).status, Status::Completed);
    let submit = |client: &DomainPipeClient, operation, kind: &str, data, streaming| {
        kernel.router().handle_frame_for_instance(client.domain_id(), client.instance_id(),
            DomainToKernelFrame::Send(OutboundMessage {
                    context: serde_json::Value::Null,
                    session: Some(operation),
                    accepts_stream: streaming,
                    seq: client.next_seq(), targets: vec!["fixture.session_work".into()],
                    message_type: kind.into(), delivery: None, params: json!({}), data,
            }),
        ).unwrap().remove(0)
    };
    let open = |client: &DomainPipeClient| {
        let id = submit(client, SessionOperation::Open, "SessionWork", json!({}), false);
        let result = receipt(client, &id, None);
        assert_eq!(result.status, Status::Completed, "{result:?}");
        result.data.unwrap()["session_id"].as_str().unwrap().to_owned()
    };
    let session_id = open(&client);
    let held = submit(&client, SessionOperation::Call { session_id: session_id.clone() },
                      "SessionValues", json!("cancel"), true);
    loop {
        if let KernelToDomainFrame::StreamChunk(result) = client.recv_frame_timeout(Duration::from_secs(5)).unwrap()
            && result.chunk.position.message_id == held
        {
            assert_eq!(result.chunk.data, 7);
            break;
        }
    }

    let mut rejected = handlers.clone();
    rejected[0]["messages"][0]["example"]["params"] = json!({"invalid": true});
    let failed = kernel.supervisor().update_process_domain(
        "fixture", Some(spec(Sdk::Python, root, "failed", rejected, false)), None, Duration::from_secs(5),
    );
    assert!(failed.is_err());
    let still_active = submit(&client, SessionOperation::Call { session_id: session_id.clone() },
                              "SessionWork", json!({}), false);
    assert_eq!(receipt(&client, &still_active, None).status, Status::Completed);
    assert!(!root.join("old.session_destroyed").exists());

    let ordinary = client.send_one(vec!["fixture.exercise".into()], "Exercise", json!({}),
                                   json!({"value": 3, "action": "hold"}));
    receipt(&client, &ordinary, Some(Status::Started));
    let old_generation = kernel.router().domain_instance_id("fixture").unwrap();
    thread::scope(|scope| {
        let update = scope.spawn(|| kernel.supervisor().update_process_domain(
            "fixture", Some(spec(Sdk::Python, root, "new", handlers, true)), None, Duration::from_secs(8),
        ));
        wait(|| root.join("new.started").exists());
        assert_eq!(kernel.router().domain_instance_id("fixture"), Some(old_generation));
        std::fs::write(root.join("new.release"), "").unwrap();
        wait(|| kernel.router().domain_instance_id("fixture") != Some(old_generation));
        std::fs::write(root.join("old.reply"), "").unwrap();
        let mut terminals = std::collections::HashMap::new();
        let mut destroyed = false;
        while terminals.len() < 2 || !destroyed {
            match client.recv_frame_timeout(Duration::from_secs(5)).unwrap() {
                KernelToDomainFrame::Receipt(result) if result.status.is_terminal() => {
                    terminals.insert(result.message_id.clone(), result);
                }
                KernelToDomainFrame::Deliver(event) if event.data["event_type"] == "SessionDestroyed" => {
                    assert_eq!(event.data["object"]["id"], session_id);
                    assert_eq!(event.data["cause"], "generation_replaced");
                    destroyed = true;
                }
                _ => {}
            }
        }
        assert_eq!(terminals[&ordinary].status, Status::Completed);
        assert_eq!(terminals[&held].status, Status::ExecutionFailed);
        assert_eq!(terminals[&held].data.as_ref().unwrap()["error"], "session_destroyed");
        wait(|| root.join("old.session_released").exists());
        update.join().unwrap().unwrap();
    });

    let obsolete = submit(&client, SessionOperation::Call { session_id: session_id.clone() },
                          "SessionWork", json!({}), false);
    assert_eq!(receipt(&client, &obsolete, None).data.unwrap()["error"], "session_unavailable");
    let fresh = open(&client);
    assert_ne!(fresh, session_id);
    assert!(!root.join("new.session_destroyed").exists());
    let successor = kernel.attach_domain("caller");
    assert_eq!(call(&successor, "kernel.events", "SubscribeDomainEvents", json!({})).status, Status::Completed);
    wait(|| root.join("new.session_destroyed").exists());
    let obsolete = submit(&successor, SessionOperation::Call { session_id: fresh.clone() },
                          "SessionWork", json!({}), false);
    assert_eq!(receipt(&successor, &obsolete, None).data.unwrap()["error"], "session_unavailable");
    let active = open(&successor);
    assert_ne!(active, fresh);
    let exiting = submit(&successor, SessionOperation::Call { session_id: active.clone() },
                         "SessionWork", json!({"exit": true}), false);
    let mut failed = false;
    let mut destroyed = false;
    while !failed || !destroyed {
        match successor.recv_frame_timeout(Duration::from_secs(5)).unwrap() {
            KernelToDomainFrame::Receipt(result) if result.message_id == exiting && result.status.is_terminal() => {
                assert_eq!(result.status, Status::ExecutionFailed);
                assert_eq!(result.data.unwrap()["cause"], "generation_disconnected");
                failed = true;
            }
            KernelToDomainFrame::Deliver(event) if event.data["event_type"] == "SessionDestroyed" => {
                assert_eq!(event.data["object"]["id"], active);
                assert_eq!(event.data["cause"], "generation_disconnected");
                destroyed = true;
            }
            _ => {}
        }
    }
}

#[test]
fn session_caller_process_exit_fails_stream_and_releases_remote_resource() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let kernel = AtelierKernel::open_with_db_and_root(root.join("test.db"), root.join("files")).unwrap();
    let contracts = session_contracts();
    kernel.supervisor()
        .spawn_process_domain(spec(Sdk::Python, root, "worker", contracts.clone(), false))
        .unwrap();
    wait(|| kernel.router().active_routes().iter().any(|route| route == "fixture.session_work"));

    let caller_program = r#"
import asyncio, json, os, sys
from pathlib import Path
from atelier_sdk import AtelierDomain

domain = AtelierDomain("session_caller")
config = json.loads(Path(sys.argv[1]).read_text())
prefix = sys.argv[2]
definition = config["handlers"][0]

@domain.handler(definition["name"], definition)
async def run(_):
    target = "fixture.session_work"
    opened = await domain.open_session(target, "SessionWork")
    async def receive(value):
        assert value == 7
        Path(prefix + ".first").touch()
        while not Path(prefix + ".exit").exists():
            await asyncio.sleep(0.005)
        os._exit(18)
    await domain.request(
        target, "SessionValues", {}, "cancel", on_chunk=receive,
        session={"operation": "call", "session_id": opened["data"]["session_id"]})

async def start():
    await domain.subscribe_domain_events()
    Path(prefix + ".started").touch()

asyncio.run(domain.run_async(on_start=start))
"#;
    let mut caller_spec = spec(Sdk::Python, root, "caller", json!([contracts[1]]), false);
    caller_spec.domain_id = "session_caller".into();
    caller_spec.args[1] = caller_program.into();
    kernel.supervisor().spawn_process_domain(caller_spec).unwrap();
    wait(|| kernel.router().active_routes().iter().any(|route| route == "session_caller.session_bridge"));
    let driver = kernel.attach_domain("driver");
    let invocation = driver.send_one(
        vec!["session_caller.session_bridge".into()], "Run", json!({}), json!({}),
    );
    wait(|| root.join("caller.first").exists());
    let stream = kernel.observer().snapshot().into_iter()
        .find(|event| event.source_domain == "session_caller" && event.message_type == "SessionValues")
        .expect("the source must have sent a session stream before the exit gate")
        .message_id;

    std::fs::write(root.join("caller.exit"), "").unwrap();
    assert_eq!(receipt(&driver, &invocation, None).status, Status::ExecutionFailed);
    wait(|| root.join("worker.session_destroyed").exists() && root.join("worker.session_released").exists());
    let terminal: Vec<_> = kernel.ledger().receipts_for_message(&stream).into_iter()
        .filter(|receipt| receipt.status.is_terminal())
        .collect();
    assert_eq!(terminal.len(), 1);
    assert_eq!(terminal[0].status, Status::ExecutionFailed);
    assert_eq!(terminal[0].data.as_ref().unwrap()["cause"], "generation_disconnected");
}

#[test]
#[ignore = "requires built Rust SDK example and Python/Node runtimes; invoked by Rust SDK CI"]
fn sdk_handler_terminal_receipts() {
    let mut failures = Vec::new();
    let target = "fixture.terminal_encoding";
    for sdk in [Sdk::Python, Sdk::Node, Sdk::Rust] {
        let dir = std::env::temp_dir().join(format!("sdk-terminal-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let kernel =
            AtelierKernel::open_with_db_and_root(dir.join("test.db"), dir.join("files")).unwrap();
        let mut handlers = definitions(1);
        handlers.as_array_mut().unwrap().push(json!({
            "name": "terminal_encoding", "purpose": "Exercise handler result encoding", "version": 1,
            "messages": [{
                "message_type": "Encode", "params_schema": {"const": {}},
                "data_schema": {"type": "object"}, "result_schema": true,
                "example": {"params": {}, "data": {"kind": "legal"}, "result": {}},
            }]
        }));
        kernel
            .supervisor()
            .spawn_process_domain(spec(sdk, &dir, "terminal", handlers, false))
            .unwrap();
        wait(|| kernel.router().active_routes().iter().any(|r| r == target));
        let client = kernel.attach_domain("caller");
        let cases: &[(&str, bool, &str)] = match sdk {
            Sdk::Python => &[
                ("decimal", false, "Decimal"),
                ("decimal", true, "Decimal"),
                ("cycle", false, "Circular"),
                ("cycle", true, "Circular"),
                ("nan", false, "range"),
                ("nan", true, "range"),
                ("inf", false, "range"),
                ("-inf", true, "range"),
                ("unprintable_error", false, "could not format exception"),
                ("surrogate_error", false, r"application diagnostic \ud800"),
                ("surrogate_encoding", false, r"encoding diagnostic \ud800"),
            ],
            Sdk::Node => &[
                ("bigint", false, "BigInt"),
                ("bigint", true, "BigInt"),
                ("cycle", false, "circular"),
                ("cycle", true, "circular"),
                ("mutated", true, "BigInt"),
                ("toJSON", true, "second serialization failed"),
                ("unprintable_error", false, "could not format exception"),
                ("unprintable_toJSON", false, "could not format exception"),
                ("json_semantics", false, ""),
                ("frame_identity", false, ""),
            ],
            Sdk::Rust => &[
                ("conversion", false, "key must be a string"),
                ("panic", false, "fixture handler panic"),
            ],
        };

        for &(kind, failure, reason) in cases.iter().chain(&[("legal", true, "")]) {
            let id = client.send_one(
                vec![target.into()],
                "Encode",
                json!({}),
                json!({"kind": kind, "failure": failure}),
            );
            assert_eq!(receipt(&client, &id, Some(Status::Started)).target, target);
            let terminal = match client.recv_frame_timeout(Duration::from_secs(2)) {
                Ok(KernelToDomainFrame::Receipt(r)) => Some(r),
                Ok(other) => panic!("unexpected frame: {other:?}"),
                Err(_) => None,
            };
            let stored = kernel.ledger().get_persisted_record(&id).unwrap();
            let next_id = client.send_one(
                vec!["fixture.exercise".into()],
                "Exercise",
                json!({}),
                json!({"value": 7}),
            );
            for status in [
                Status::Sent,
                Status::Received,
                Status::Started,
                Status::Completed,
            ] {
                let KernelToDomainFrame::Receipt(next) =
                    client.recv_frame_timeout(Duration::from_secs(5)).unwrap()
                else {
                    panic!("expected a receipt for the next legal call");
                };
                assert_eq!(
                    (next.message_id.as_str(), next.status),
                    (next_id.as_str(), status)
                );
                if status == Status::Completed {
                    assert_eq!(next.data, Some(json!({"value": 7})));
                }
            }
            eprintln!(
                "{sdk:?} {kind}/{failure} {id}: caller={terminal:?}, ledger={:?}, next=completed",
                stored.status,
            );
            let Some(terminal) = terminal else {
                failures.push(format!(
                    "{sdk:?} {kind}/{failure}: no terminal receipt (ledger {:?})",
                    stored.status
                ));
                continue;
            };
            assert_eq!(
                (terminal.message_id.as_str(), terminal.target.as_str()),
                (id.as_str(), target)
            );
            assert_eq!(
                (stored.target.as_str(), stored.status, &stored.data),
                (target, terminal.status, &terminal.data)
            );
            let observations = kernel.observer().snapshot();
            assert_eq!(
                observations
                    .iter()
                    .filter(|event| event.message_id == id && event.status.is_terminal())
                    .count(),
                1
            );
            let payload = terminal.data.unwrap();
            if kind == "json_semantics" {
                assert_eq!(terminal.status, Status::Completed);
                assert_eq!(payload, json!({"nonfinite": null}));
            } else if kind == "frame_identity" {
                assert_eq!(terminal.status, Status::Completed);
                assert_eq!(payload, json!({"value": 1}));
            } else {
                assert_eq!(terminal.status, Status::ExecutionFailed);
                if kind == "legal" {
                    assert_eq!(
                        payload,
                        json!({"code": "expected", "details": [null, false, 4]})
                    );
                } else {
                    assert_eq!(
                        payload["error"],
                        if kind == "conversion" {
                            "conversion"
                        } else {
                            "handler_exception"
                        }
                    );
                    if !payload["reason"].as_str().unwrap().contains(reason) {
                        failures.push(format!(
                            "{sdk:?} {kind}/{failure}: unexpected diagnostic {payload}"
                        ));
                    }
                }
            }
        }
        let exited = call(&client, target, "Encode", json!({"kind": "exit"}));
        assert_eq!(exited.status, Status::ExecutionFailed);
        assert_eq!(
            exited.data.as_ref().unwrap()["error"],
            "target_domain_faulted"
        );
        let stored = kernel
            .ledger()
            .get_persisted_record(&exited.message_id)
            .unwrap();
        assert_eq!((stored.status, stored.data), (exited.status, exited.data));
        eprintln!("{sdk:?} process exit: caller and ledger agree on target_domain_faulted");
        drop(client);
        drop(kernel);
        std::fs::remove_dir_all(dir).unwrap();
    }
    assert!(failures.is_empty(), "terminal receipt failures: {failures:?}");
}

#[test]
#[ignore = "requires built Rust SDK example and Python/Node runtimes; invoked by Rust SDK CI"]
fn sdk_ipc_large_responses_keep_original_status_and_content() {
    const LIMIT: usize = 16 * 1024 * 1024;
    let target = "fixture.sized_response";
    for sdk in [Sdk::Python, Sdk::Node, Sdk::Rust] {
        let dir = tempfile::tempdir().unwrap();
        let kernel = AtelierKernel::new_in_memory().unwrap();
        let mut handlers = definitions(1);
        handlers.as_array_mut().unwrap().extend([
            sized_handler("sized_response", "SizedResponse"),
            sized_handler("sized_bridge", "SizedBridge"),
        ]);
        let mut process = spec(sdk, dir.path(), "size", handlers, false);
        process.auto_restart = true;
        let pid = kernel.spawn_process_domain(process).unwrap();
        wait(|| kernel.router().active_routes().iter().any(|r| r == target));
        let generation = kernel.router().domain_instance_id("fixture").unwrap();
        let routes = kernel.router().active_routes();
        let client = kernel.attach_domain("caller");

        let ordinary = call(
            &client,
            "fixture.exercise",
            "Exercise",
            json!({"value": 42}),
        );
        assert_eq!(ordinary.status, Status::Completed);
        assert_eq!(ordinary.data, Some(json!({"value": 42})));

        let near_limit_id = client.send_one(
            vec!["fixture.sized_bridge".into()],
            "SizedBridge",
            json!({}),
            json!({"wire_bytes": LIMIT - 512}),
        );
        let near_limit =
            receipt_with_timeout(&client, &near_limit_id, None, Duration::from_secs(45));
        assert_eq!(near_limit.status, Status::Completed);
        let near_limit = near_limit.data.unwrap();
        assert_eq!(near_limit["status"], "completed");
        assert!(near_limit["payload_bytes"].as_u64().unwrap() > (LIMIT - 1024) as u64);

        let concurrent = client.send_one(
            vec!["fixture.exercise".into()],
            "Exercise",
            json!({}),
            json!({"action": "hold", "value": 7}),
        );
        receipt(&client, &concurrent, Some(Status::Started));
        for (wire_bytes, failure) in [(LIMIT + 1, false), (LIMIT + 1024, true)] {
            let id = client.send_one(
                vec![target.into()], "SizedResponse", json!({}),
                json!({"wire_bytes": wire_bytes, "failure": failure}),
            );
            let result = receipt_with_timeout(&client, &id, None, Duration::from_secs(45));
            assert_eq!(result.status, if failure { Status::ExecutionFailed } else { Status::Completed });
            assert_eq!(result.target, target);
            let payload = result.data.as_ref().unwrap()["payload"].as_str().unwrap();
            assert_eq!(payload, "é".repeat(wire_bytes / 2) + &"x".repeat(wire_bytes % 2));
            let stored = kernel
                .ledger()
                .get_persisted_record(&result.message_id)
                .unwrap();
            assert_eq!(
                (stored.status, stored.data),
                (result.status, result.data)
            );
            assert_eq!(
                kernel
                    .observer()
                    .snapshot()
                    .iter()
                    .filter(|event| {
                        event.message_id == result.message_id && event.status.is_terminal()
                    })
                    .count(),
                0, "result exceeds the independent observer history window"
            );
        }

        let forwarded_id = client.send_one(
            vec!["fixture.sized_bridge".into()],
            "SizedBridge",
            json!({}),
            json!({"wire_bytes": LIMIT + 1024 * 1024}),
        );
        let forwarded = receipt_with_timeout(&client, &forwarded_id, None, Duration::from_secs(45));
        assert_eq!(forwarded.status, Status::Completed);
        let forwarded = forwarded.data.unwrap();
        assert_eq!(forwarded["status"], "completed");
        assert_eq!(forwarded["payload_bytes"], LIMIT + 1024 * 1024);

        std::fs::write(dir.path().join("size.reply"), "").unwrap();
        let unaffected = receipt(&client, &concurrent, None);
        assert_eq!(unaffected.status, Status::Completed);
        assert_eq!(unaffected.data, Some(json!({"value": 7})));
        let next = call(&client, "fixture.exercise", "Exercise", json!({"value": 9}));
        assert_eq!(next.status, Status::Completed);
        assert_eq!(next.data, Some(json!({"value": 9})));
        assert_eq!(kernel.supervisor().get_pid("fixture"), Some(pid));
        assert_eq!(
            kernel.router().domain_instance_id("fixture"),
            Some(generation)
        );
        assert_eq!(kernel.router().active_routes(), routes);
        eprintln!("{sdk:?}: 17 MiB forwarded; PID {pid} generation {generation} unchanged");
    }
}

#[test]
#[ignore = "requires native Python SDK; invoked by Rust SDK CI"]
fn sdk_ipc_disconnect_still_fails_pending_call_and_restarts_domain() {
    let dir = tempfile::tempdir().unwrap();
    let kernel = AtelierKernel::new_in_memory().unwrap();
    let mut handlers = definitions(1);
    handlers
        .as_array_mut()
        .unwrap()
        .push(sized_handler("sized_response", "SizedResponse"));
    let mut process = spec(Sdk::Python, dir.path(), "broken", handlers, false);
    process.auto_restart = true;
    let pid = kernel.spawn_process_domain(process).unwrap();
    let target = "fixture.sized_response";
    wait(|| kernel.router().active_routes().iter().any(|r| r == target));
    let generation = kernel.router().domain_instance_id("fixture").unwrap();
    let client = kernel.attach_domain("caller");
    let failed = call(
        &client,
        target,
        "SizedResponse",
        json!({"disconnect": true}),
    );
    assert_eq!(failed.status, Status::ExecutionFailed);
    assert_eq!(failed.data.unwrap()["error"], "target_domain_faulted");
    wait(|| {
        kernel
            .router()
            .domain_instance_id("fixture")
            .is_some_and(|id| id > generation)
            && kernel.router().active_routes().iter().any(|r| r == target)
    });
    let replacement = kernel.supervisor().get_pid("fixture").unwrap();
    assert_ne!(replacement, pid);
    let next = call(&client, "fixture.exercise", "Exercise", json!({"value": 9}));
    assert_eq!(next.status, Status::Completed);
    assert_eq!(next.data, Some(json!({"value": 9})));
    eprintln!("Python IPC EOF: PID {pid} replaced by {replacement} after correlated failure");
}

fn sized_handler(name: &str, message_type: &str) -> Value {
    json!({
        "name": name, "purpose": "Exercise sized IPC responses", "version": 1,
        "messages": [{
            "message_type": message_type, "params_schema": {"const": {}},
            "data_schema": {"type": "object"}, "result_schema": {"type": "object"},
            "example": {"params": {}, "data": {"wire_bytes": 1024}, "result": {}},
        }],
    })
}

#[test]
#[ignore = "requires built Rust SDK example and Python/Node runtimes; invoked by Rust SDK CI"]
fn system_event_names_also_work_as_business_messages_in_all_sdks() {
    let kinds = [
        "LogEvent",
        "NotifyEvent",
        "ObservationEvent",
        "TelemetryEvent",
        "KernelStats",
    ];
    let messages: Vec<_> = kinds
        .iter()
        .map(|kind| {
            json!({"message_type": kind, "params_schema": {"const": {}},
               "data_schema": {"type": "object"}, "result_schema": {"type": "object"},
               "example": {"params": {}, "data": {}, "result": {}}})
        })
        .collect();
    let handlers = json!([
        {"name": "collision", "purpose": "Echo business messages", "version": 1, "messages": messages},
        {"name": "events", "purpose": "Read system callbacks", "version": 1, "messages": [{
            "message_type": "ReadEvents", "params_schema": {"const": {}}, "data_schema": {"const": {}},
            "result_schema": {"type": "array"}, "example": {"params": {}, "data": {}, "result": []}
        }]},
    ]);
    for sdk in [Sdk::Python, Sdk::Node, Sdk::Rust] {
        let dir = std::env::temp_dir().join(format!("sdk-event-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let k =
            AtelierKernel::open_with_db_and_root(dir.join("test.db"), dir.join("files")).unwrap();
        k.supervisor()
            .spawn_process_domain(spec(sdk, &dir, "events", handlers.clone(), false))
            .unwrap();
        wait(|| {
            dir.join("events.started").exists()
                && k.router()
                    .active_routes()
                    .iter()
                    .any(|route| route == "fixture.collision")
        });
        let client = k.attach_domain("caller");
        for kind in kinds {
            let data = json!({"fixture_business": kind});
            let id = client.send_one(
                vec!["fixture.collision".into()],
                kind,
                json!({}),
                data.clone(),
            );
            for status in [
                Status::Sent,
                Status::Received,
                Status::Started,
                Status::Completed,
            ] {
                let KernelToDomainFrame::Receipt(r) = client
                    .recv_frame_timeout(Duration::from_secs(5))
                    .unwrap_or_else(|err| panic!("{sdk:?} {kind} {status:?}: {err}"))
                else {
                    panic!("expected business receipt")
                };
                assert_eq!(
                    (r.message_id.as_str(), r.status),
                    (id.as_str(), status),
                    "{sdk:?} {kind}"
                );
                if status == Status::Completed {
                    assert_eq!(r.data, Some(data.clone()), "{sdk:?} {kind}");
                }
            }
        }
        k.logger().info("TEST", "fixture", "SDK system log probe");
        assert_eq!(
            call(
                &client,
                "kernel.notify",
                "SdkNotifyProbe",
                json!({"message": "SDK system notification probe"})
            )
            .status,
            Status::Completed
        );
        assert_eq!(
            call(
                &client,
                "kernel.telemetry",
                "SdkTelemetryProbe",
                json!({"value": 42})
            )
            .status,
            Status::Completed
        );

        wait(|| {
            let response = call(&client, "fixture.events", "ReadEvents", json!({}));
            assert_eq!(response.status, Status::Completed, "{sdk:?}: {response:?}");
            let events = response.data.unwrap();
            let events = events.as_array().unwrap();
            assert!(
                events
                    .iter()
                    .all(|event| event[1].get("fixture_business").is_none()),
                "{sdk:?}"
            );
            events
                .iter()
                .any(|e| e[0] == "log" && e[1]["message"] == "SDK system log probe")
                && events
                    .iter()
                    .any(|e| e[0] == "notify" && e[1]["message"] == "SDK system notification probe")
                && events
                    .iter()
                    .any(|e| e[0] == "telemetry" && e[1]["metric_name"] == "SdkTelemetryProbe")
                && events.iter().any(|e| {
                    e[0] == "observation"
                        && e[1]["target"] == "fixture.collision"
                        && e[1]["status"] == "completed"
                        && e[1]["stats"]["kernel_instance"].is_string()
                })
        });
        drop(client);
        drop(k);
        std::fs::remove_dir_all(dir).unwrap();
    }
}


#[test]
#[ignore = "requires built Rust SDK example and Python/Node runtimes"]
fn sdk_payload_matrix() {
    let full = std::env::var_os("ATELIER_LARGE_MATRIX").is_some();
    let mib = 1024 * 1024;
    for sdk in [Sdk::Python, Sdk::Node, Sdk::Rust] {
        let dir = tempfile::tempdir().unwrap();
        let db = dir.path().join("matrix.db");
        let k = AtelierKernel::open_with_db_and_root(&db, dir.path().join("files")).unwrap();
        k.logger().set_console_enabled(false);
        let messages: Vec<_> = ["Durable", "Volatile", "Ephemeral"].into_iter().map(|kind| json!({
            "message_type":kind, "params_schema": {"type":"object"},
            "data_schema": {"type":"object"}, "result_schema": {"type":"object"},
            "example":{"params":{}, "data":{}, "result":{}}
        })).collect();
        let handlers: Vec<_> = ["scalar","collision","convert"].into_iter().map(|name|
            json!({"name":name, "version":1, "purpose":"Echo payload", "messages":messages})
        ).collect();
        let target = k.spawn_process_domain(spec(sdk, dir.path(), "matrix", json!(handlers), false)).unwrap();
        let mut driver = DomainProcessSpec::new("source", if cfg!(windows) {"python"} else {"python3"},
            vec![Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/cases/sdk/fixtures/payload_probe.py").to_string_lossy().into_owned()]);
        driver.env.insert("PYTHONPATH".into(), Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/ffi/python").to_string_lossy().into_owned());
        driver.auto_restart = false;
        let source = k.spawn_process_domain(driver).unwrap();
        wait(|| ["source.probe","fixture.scalar","fixture.collision"].iter()
            .all(|route| k.router().active_routes().iter().any(|active| active == route)));
        let client = k.attach_domain("client");
        let sql = rusqlite::Connection::open(&db).unwrap();
        if matches!(sdk, Sdk::Python | Sdk::Node) {
            let failed = call(&client, "fixture.scalar", "Durable",
                json!({"__atelier_file__":{"virtual_path":"vfs://missing-file.bin"}}));
            assert_eq!(failed.status, Status::ExecutionFailed);
            let details = failed.data.unwrap();
            assert_eq!(details["cause"]["error"], "object_not_found", "{sdk:?} {details}");
        } else {
            let failed = call(&client, "fixture.convert", "Durable", json!({}));
            assert_eq!(failed.status, Status::ExecutionFailed);
            let details = failed.data.unwrap();
            assert_eq!(details["error"], "conversion_failed");
            assert!(details["reason"].as_str().unwrap().contains("u64"));
        }
        let mut cases = vec![(65536, "Volatile", 2, 1), (17*mib, "Durable", 1, 1)];
        if full {
            cases.extend([(32*mib, "Volatile", 1, 1), (64*mib, "Ephemeral", 1, 1),
                (96*mib, "Durable", 1, 1), (17*mib, "Durable", 2, 1)]);
            cases.extend([(17*mib, "Durable", 1, 2); 3]);
        }
        for (bytes, kind, fanout, concurrent) in cases {
            let label = format!("{sdk:?} {bytes} {kind} {fanout} {concurrent}");
            eprintln!("BEGIN88 {label} {} {source} {target}", std::process::id());
            let now = Instant::now();
            let id = client.send_one(vec!["source.probe".into()], "Probe", json!({}), json!([bytes,kind,fanout,concurrent]));
            let result = receipt_with_timeout(&client, &id, None, Duration::from_secs(180));
            let elapsed = now.elapsed();
            assert_eq!(result.status, Status::Completed, "{label} {:?}", result.data);
            let result = result.data.unwrap();
            assert_eq!(result.as_array().unwrap().len(), concurrent);
            for group in result.as_array().unwrap() {
                for id in group["ids"].as_array().unwrap() {
                    let rows: i64 = sql.query_row("SELECT count(*) FROM audit WHERE message_id=? AND status='completed'",
                        [id.as_str().unwrap()], |r| r.get(0)).unwrap();
                    assert_eq!(rows, i64::from(kind == "Durable"));
                }
            }
            let pending: i64 = sql.query_row("SELECT (SELECT count(*) FROM messages)+(SELECT count(*) FROM kernel_outbox)", [], |r|r.get(0)).unwrap();
            assert_eq!(pending, 0);
            assert_eq!(k.supervisor().get_pid("fixture"), Some(target));
            assert_eq!(k.supervisor().get_pid("source"), Some(source));
            eprintln!("END88 {label} {:.3} {result}", elapsed.as_secs_f64()*1000.);
            if full { thread::sleep(Duration::from_millis(650)); }
        }
        assert_eq!(sql.query_row("PRAGMA integrity_check", [], |r|r.get::<_,String>(0)).unwrap(), "ok");
    }
}
