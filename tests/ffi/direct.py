"""Direct ctypes peer and assertions for the five independent ABI domains."""
import ctypes as c
import json
import os
import threading
import time

lib = c.CDLL(os.environ["ATELIER_CLIENT"])
U, S, P = c.c_uint64, c.c_char_p, c.c_void_p
callback = c.CFUNCTYPE(P, U, S)
facilities = dict(registry="QueryHandlers", storage="StorageQuery", logger="QueryProgress",
                  telemetry="SubscribeTelemetry", notify="SubscribeNotify", runtime="QueryRuntime",
                  observer="SubscribeObserver", events="SubscribeDomainEvents", supervisor="StopDomain")
for name, args in {
    "new_staging_file":[U], "put_object":[U,S,S], "file_reference":[U,S,S],
    "bindings":[U], "shutdown":[U], "wait_cancelled":[U], "fanout":[U,S,S,S], "log":[U,S,S,S], "open":[S], "run":[U,S,P,P], "close":[U], "handler":[U,S,P], "on":[U,S,P],
    "ok":[S], "fail":[S], "request":[U,S,S,S,P], "emit":[U,S], "describe":[U],
    "begin":[U,S,S,S,P,P], "cancel":[U,U], "period":[U,S,P],
    **{key:[U,S,S] for key in facilities}
}.items():
    fn = getattr(lib, "atelier_" + name)
    fn.argtypes, fn.restype = args, P
lib.atelier_free.argtypes, lib.atelier_free.restype = [P], None
assert lib.atelier_version() >= 0x20000


def encode(value):
    return json.dumps(value).encode()


def take(p):
    assert p
    try:
        answer = json.loads(c.string_at(p))
        assert "ok" in answer, answer
        return answer["ok"]
    finally:
        lib.atelier_free(p)


snapshot = threading.Event()
closed = threading.Event()
cancelled = threading.Event()


@callback
def finish(scope, data):
    closed.set()


@callback
def changed(scope, data):
    if json.loads(data)["kind"] == "snapshot_complete":
        snapshot.set()


@callback
def start(scope, _):
    try:
        take(lib.atelier_bindings(scope))
        for name, operation in facilities.items():
            body = b'{"params":{"domain":"absent_direct_test"}}' if name == "supervisor" else None
            take(getattr(lib, "atelier_" + name)(scope, operation.encode(), body))
    except Exception as e:
        return lib.atelier_fail(encode(str(e)))


@callback
def exercise(scope, data):
    try:
        msg = json.loads(data)
        if msg["message_type"] == "Catalog":
            return lib.atelier_describe(scope)
        if msg["message_type"] == "Finish":
            return lib.atelier_shutdown(scope)
        assert snapshot.is_set()
        if msg.get("result_mode") == "stream":
            try:
                take(lib.atelier_emit(scope, b"7"))
            except AssertionError:
                if take(lib.atelier_wait_cancelled(scope))["error"] == "stream_cancelled":
                    cancelled.set()
                raise
        if msg["message_type"] == "Plain":
            take(lib.atelier_log(scope, b"info", b"plain", None))
        return lib.atelier_request(scope, b"order.echo", b"echo", None, None)
    except Exception as e:
        return lib.atelier_fail(encode(str(e)))


arrived, release, completed = threading.Event(), threading.Event(), threading.Event()
outcome = []


@callback
def pause(_, data):
    arrived.set()
    release.wait(10)


@callback
def done(_, data):
    outcome.append(json.loads(data))
    completed.set()


@callback
def work(scope, _):
    return lib.atelier_log(scope, b"info", b"direct period", None)


@callback
def check(scope, data):
    try:
        target = json.loads(data)["data"]["target"].encode()
        chunks = []

        @callback
        def consume(_, value):
            chunks.append(json.loads(value))

        def request(kind, session=None, chunk=None, delivery=None):
            options = {}
            if session:
                options["session"] = session
            if delivery:
                options["delivery"] = delivery
            body = encode(options) if options else None
            return take(lib.atelier_request(scope, target, kind, body, chunk))

        description = request(b"Catalog")["data"]
        assert description["abi"] == {"major":2, "minor":0}
        delivery = {"enum": ["durable", "volatile"], "default": "durable"}
        assert description["request"]["delivery"] == description["fanout"]["delivery"] == delivery
        modes = description["handler"]["messages"]
        assert modes["result_mode"]["default"] == "single"
        assert modes["interaction_mode"]["default"] == "ordinary"
        rows = description["facilities"]
        assert {row["method"] for row in rows} == {"atelier_"+key for key in facilities}
        for row in rows:
            getattr(lib, row["method"])
            assert row["method"] + "(" in description["declarations"]
            operation = facilities[row["handler"]]
            message, = (m for m in row["contract"]["messages"] if m.get("message_type") == operation)
            assert message["protocol"] == "domain_message"
            assert {"purpose","params_schema","data_schema","result_schema","example"} <= message.keys()
        assert [{k:v for k,v in row.items() if k!="method"} for row in rows] == take(
            lib.atelier_registry(scope,b"QueryHandlers",b'{"params":{"scope":"builtin"}}'))["handlers"]
        # Validate the live machine-readable descriptions rather than a copied catalog.
        statuses = description["response"]["statuses"]
        assert "native handler processing" in statuses["contract_invalid"]
        assert {"runtime_error", "file_io", "unknown_message", "local_wait_failed"} <= statuses.keys()
        assert description["handler"]["messages"]["schema_extension"]["x-atelier-c4"]["value"] is True
        assert description["run_options"]["storage_associations"]["items"]["required"] == ["group_id","record_id","path"]
        assert "source generation" in description["request"]["delivery_semantics"]["durable"]
        assert "ordinary single-result only" in description["fanout"]["mode"]
        by_type = {m["message_type"]: m for row in rows for m in row["contract"]["messages"] if "message_type" in m}
        assert "Always uses ephemeral" in by_type["StorageAssociationQuery"]["purpose"]
        for kind in ["StorageInsert", "StorageUpdate"]:
            assert by_type[kind]["params_schema"]["properties"]["permanent"]["default"] is False
        assert "does not renew records" in by_type["StorageQuery"]["purpose"]
        assert "params are not injected" in by_type["TelemetryEvent"]["purpose"]
        props = by_type["QueryLogs"]["result_schema"]["properties"]["logs"]["items"]["properties"]["causal"]["properties"]
        assert {"group_id", "parent_group_id", "period_id", "parent_period_id", "source_message_id"} <= props.keys()
        assert "records_missed" in by_type["QueryRuntime"]["result_schema"]["properties"]["logging"]["properties"]
        take(lib.atelier_log(scope, b"info", b"check", None))
        plain = request(b"Plain")
        assert plain["policy"] == "durable"
        assert request(b"Plain", delivery="volatile")["policy"] == "volatile"
        child = plain["data"]
        assert child["data"]["echo_from"] == "order.echo", child
        deadline = time.monotonic() + 5
        while True:
            history = take(lib.atelier_logger(scope,b"QueryLogs",encode({"params":{
                "message_id":plain["message_id"],"limit":1}})))
            if history["logs"] or time.monotonic() >= deadline:
                break
            time.sleep(.02)
        assert history["logs"], history
        causal = history["logs"][0]["causal"]
        assert causal["message_id"] == plain["message_id"], causal
        assert causal["parent_period_id"] == causal["source_message_id"] == json.loads(data)["message_id"], causal
        silent = take(lib.atelier_logger(scope,b"QueryLogs",encode({"params":{"message_id":child["message_id"]}})))
        assert silent["logs"] == [], silent
        assert request(b"Flow",chunk=consume)["data"]["status"] == "completed"
        sid = request(b"Open", {"operation":"open"})["data"]["session_id"]
        assert request(b"SessionFlow", {"operation":"call","session_id":sid}, consume)["data"]["status"] == "completed"
        assert chunks == [7,7], chunks
        assert request(b"SessionClose", {"operation":"close","session_id":sid})["data"]["closed"]
        if target == b"direct_python.exercise":
            staging = take(lib.atelier_new_staging_file(scope))
            with open(staging, "wb") as handle:
                handle.write(b"direct")
            logical = b"direct.txt"
            take(lib.atelier_put_object(scope, logical, staging.encode()))
            ref = take(lib.atelier_file_reference(scope, logical, None))
            assert ref["access_path"]=="objects/direct_python/direct.txt" and "physical_path" not in ref, ref
            params = encode({"params":{"virtual_path":ref["virtual_path"]}})
            stored = take(lib.atelier_storage(scope, b"StorageObjectGet", params))
            with open(stored["access_path"], "rb") as handle:
                assert handle.read() == b"direct"
            take(lib.atelier_storage(scope, b"StorageObjectDelete", params))
            take(lib.atelier_period(scope, b"direct", work))
            batch = take(lib.atelier_fanout(scope, b'["order.echo"]', b"echo", None))
            assert batch[0]["ok"]["data"]["echo_from"] == "order.echo", batch
            for address in (target, b"invalid"):
                take(lib.atelier_begin(scope, address, b"Plain", None, None, done))
                assert completed.wait(5) and len(outcome) == 1, outcome
                result = outcome.pop()
                if address == target:
                    assert result["ok"]["data"]["data"]["echo_from"] == "order.echo", result
                else:
                    assert result["error"]["status"] == "target_invalid", result
                completed.clear()
            job = take(lib.atelier_begin(scope, target, b"Flow", None, pause, done))
            try:
                assert arrived.wait(5)
                assert take(lib.atelier_cancel(scope, job))
                assert completed.wait(5)
                assert cancelled.wait(5), "producer missed cancellation"
                assert outcome[0]["error"]["status"] == "invocation_abandoned", outcome
            finally:
                release.set()
        return lib.atelier_ok(b'{"verified":true}')
    except Exception as e:
        return lib.atelier_fail(encode(repr(e)))


h = take(lib.atelier_open(os.environ["DIRECT_OPEN"].encode()))
take(lib.atelier_handler(h, os.environ["DIRECT_HANDLER"].encode(), exercise))
take(lib.atelier_handler(h, os.environ["DIRECT_CHECK"].encode(), check))
take(lib.atelier_on(h,b"domain_event",changed))
try:
    take(lib.atelier_run(h,None,start,finish))
finally:
    take(lib.atelier_close(h))
assert closed.is_set()
with open(os.environ["DIRECT_FINISHED"], "w"):
    pass
