"""Test-only driver for running the pre-migration regression vectors unchanged."""
import asyncio
import contextlib
import contextvars
import ctypes as c
import inspect
import json
import os
import sys
from pathlib import Path
from types import SimpleNamespace

root = Path(__file__).resolve().parents[3]
runtime = Path(os.environ["ATELIER_CLIENT"]).parent if "ATELIER_CLIENT" in os.environ else root / "client"
sys.path.insert(0, str(runtime / "c4"))
from files import Files, DomainExecutionFailed, DomainRequestError

name = {"win32": "atelier_client.dll", "darwin": "libatelier_client.dylib"}.get(sys.platform, "libatelier_client.so")
program = os.environ.get("NATIVE_VECTOR")
if program:
    from native_vectors import NativeVectors
else:
    lib = c.CDLL(os.environ.get("ATELIER_CLIENT", str(root / "target/debug/deps" / name)))
    for fn, args in [(lib.atelier_open, [c.c_char_p]), (lib.atelier_call, [c.c_uint64, c.c_char_p]),
                     (lib.atelier_next, [c.c_uint64]), (lib.atelier_close, [c.c_uint64])]:
        fn.argtypes, fn.restype = args, c.c_void_p
    lib.atelier_free.argtypes, lib.atelier_free.restype = [c.c_void_p], None
    assert lib.atelier_version() >> 16 == 1


def unwrap(r):
    if "error" in r:
        if r["error"]["status"] == "local_timeout":
            raise asyncio.TimeoutError()
        raise DomainRequestError(**r["error"])
    return r["ok"]


def take(p):
    if not p:
        raise RuntimeError("ABI panic")
    try:
        return unwrap(json.loads(c.string_at(p)))
    finally:
        lib.atelier_free(p)


def encode(obj):
    return json.dumps(obj, allow_nan=False, ensure_ascii=False).encode()


def exception(error):
    try:
        reason = str(error)
    except Exception:
        reason = "could not format exception"
    return {"error": "handler_exception", "reason": reason.encode("utf8", "backslashreplace").decode()}


async def invoke(fn, *args):
    value = fn(*args)
    return await value if inspect.isawaitable(value) else value


class AtelierDomain(Files):
    def __init__(self, domain):
        super().__init__()
        self.domain = domain
        self.handlers, self.listeners, self.jobs = {}, {}, {}
        self.contracts = []
        self.scope = contextvars.ContextVar("scope", default=None)
        self.logger = SimpleNamespace(**{
            level: lambda message, level=level, **fields: self._call("log", level=level, message=message, fields=fields)
            for level in ("info", "debug", "warn", "error")})

    def handler(self, name, contract):
        def register(fn):
            self.contracts.append(dict(contract, name=name) if isinstance(contract, dict) else contract)
            self.handlers[name] = fn
            return fn
        return register

    def _call(self, op, **args):
        if self.scope.get() and op not in ("reply", "cancel"):
            args["context"] = self.scope.get()
        command = encode(dict(args, op=op))
        if program:
            return unwrap(self.native.call(command, op))
        return take(lib.atelier_call(self.handle, command))

    async def submit(self, op, *, timeout=None, callback=None, **args):
        if timeout is not None:
            args["timeout_ms"] = int(timeout * 1000)
        job = self._call(op, **args, **{"async": True})
        future = asyncio.get_running_loop().create_future()
        self.jobs[job] = (future, callback)
        try:
            return await future
        except asyncio.CancelledError:
            self._call("cancel", id=job)
            raise
        finally:
            self.jobs.pop(job, None)

    async def dispatch(self, event):
        kind, data = event["event"], event["data"]
        if "id" not in event:
            for fn in self.listeners.get(kind, []):
                await invoke(fn, data)
            return
        key = event["id"]
        if kind in ("handler", "chunk"):
            self.scope.set(key)
        try:
            if kind == "handler":
                fn = self.handlers[data["target"].split(".", 1)[1]]
                data["data"] = await self._decode_files(data["data"])
                session = data.get("session", {})
                msg = SimpleNamespace(**data, session_id=session.get("session_id"),
                                      opening=session.get("opening", False),
                                      wait_cancelled=lambda: self.submit("wait_cancelled", id=key))
                value = await invoke(fn, msg)
            elif kind == "chunk":
                if event["operation"] not in self.jobs:
                    return
                await invoke(self.jobs[event["operation"]][1], data)
                value = None
            else:
                value = await invoke(self.hooks[kind])
            self._call("reply", id=key, data=value)
        except Exception as error:
            payload = error.payload if isinstance(error, DomainExecutionFailed) else exception(error)
            try:
                self._call("reply", id=key, failure=payload)
            except (TypeError, ValueError) as e:
                self._call("reply", id=key, failure=exception(e))

    async def run_async(self, *, on_start=None, on_close=None, storage_associations=None):
        config = encode(dict(
            abi=1, domain=self.domain, handlers=self.contracts,
            events=["ready_result", "domain_event", "receipt", "observation", "telemetry", "log", "notify"]))
        if program:
            self.native = NativeVectors(program, config)
        else:
            self.handle = take(lib.atelier_open(config))
        self.hooks = dict(start=on_start, close=on_close)
        run = self._call("run", **{"async": True, "start": bool(on_start), "close": bool(on_close),
                                    "storage_associations": storage_associations})
        try:
            while True:
                if program:
                    event = unwrap(await asyncio.to_thread(self.native.next))
                else:
                    event = take(await asyncio.to_thread(lib.atelier_next, self.handle))
                if event["event"] == "period":
                    self.jobs[event["operation"]][0].set_result(event["id"])
                elif event["event"] == "result":
                    if run == event["id"]:
                        return unwrap(event["data"])
                    entry = self.jobs.get(event["id"])
                    if entry and not entry[0].done():
                        try:
                            entry[0].set_result(unwrap(event["data"]))
                        except Exception as e:
                            entry[0].set_exception(e)
                else:
                    asyncio.create_task(self.dispatch(event))
        finally:
            if program:
                self.native.close()
            else:
                take(lib.atelier_close(self.handle))

    def shutdown(self):
        self._call("shutdown")

    def capture_context(self):
        captured = self._call("capture_context")

        @contextlib.asynccontextmanager
        async def scope():
            token = self.scope.set(captured)
            try:
                yield
            finally:
                self.scope.reset(token)
                self._call("release_context", id=captured)
        return scope()

    @contextlib.asynccontextmanager
    async def period(self, name):
        started = asyncio.get_running_loop().create_future()
        job = self._call("period", name=name, **{"async": True})
        self.jobs[job] = (started, None)
        try:
            try:
                key = await started
            except DomainRequestError as e:
                raise RuntimeError(str(e)) from e
            token = self.scope.set(key)
            try:
                yield
            except asyncio.CancelledError:
                self._call("cancel", id=job)
                raise
            except Exception:
                self._call("reply", id=key, failure={})
                raise
            else:
                self._call("reply", id=key)
            finally:
                self.scope.reset(token)
        finally:
            self.jobs.pop(job, None)

    @property
    def bindings(self):
        return self._call("bindings")

    def stats(self):
        return self._call("stats")

    def report_receipt(self, message_id, target, status, data=None):
        self._call("report_receipt", message_id=message_id, target=target, status=status, data=data)

    def forget_result(self, message_id):
        return self._call("forget_result", message_id=message_id)

    async def send(self, targets, message_type, params=None, data={}, **kw):
        single = isinstance(targets, str)
        ids = await self.submit("send", targets=[targets] if single else targets, message_type=message_type,
                                params=params or {}, data=self._encode_files(data), **kw)
        return ids[0] if single else ids

    def request(self, target, message_type, params=None, data={}, *, session=None, on_chunk=None, **kw):
        if session:
            kw["session_id"] = session["session_id"]
        return self.submit("request", target=target, message_type=message_type, params=params or {},
                           data=self._encode_files(data), stream=bool(on_chunk), callback=on_chunk, **kw)

    def open_session(self, target, message_type, params=None, data={}):
        return self.submit("open_session", target=target, message_type=message_type, params=params or {}, data=data)

    def close_session(self, target, session_id):
        return self.submit("close_session", target=target, session_id=session_id)

    async def emit_stream(self, message_id, data):
        try:
            await self.submit("emit_stream", message_id=message_id, data=data)
        except DomainRequestError as e:
            raise DomainExecutionFailed(e.data) from e

    def wait_result(self, message_id, **kw):
        return self.submit("wait_result", message_id=message_id, **kw)

    async def wait_results(self, message_ids, **kw):
        result = []
        for item in await self.submit("wait_results", message_ids=message_ids, **kw):
            try:
                result.append(unwrap(item))
            except Exception as e:
                result.append(e)
        return result

    def notify(self, level, message, title="", details=None):
        return self.submit("notify", level=level, message=message, title=title, details=details or {})

    def storage_insert(self, record_id, category, data, upsert=True, **kw):
        return self.submit("storage_insert", record_id=record_id, category=category, data=self._encode_files(data), upsert=upsert, **kw)

    def storage_update(self, record_id, data, patch=True, **kw):
        return self.submit("storage_update", record_id=record_id, data=self._encode_files(data), patch=patch, **kw)

    def storage_delete(self, record_id=None, category=None):
        return self.submit("storage_delete", params={k:v for k,v in dict(record_id=record_id, category=category).items() if v is not None})

    def storage_association_query(self, group_id=None):
        return self.submit("storage_association_query", group_id=group_id)

    async def storage_query(self, **params):
        return await self._decode_files(await self.submit("storage_query", params=params))

    def __getattr__(self, name):
        if name.startswith("on_"):
            return lambda fn: self.listeners.setdefault(name[3:], []).append(fn)
        if name.startswith(("subscribe_", "unsubscribe_", "query_")):
            return lambda **kw: self.submit(name, params=kw)
        if name.startswith("supervisor_"):
            return lambda domain, **kw: self.submit(name, domain=domain, params=dict(domain=domain, **kw))
        raise AttributeError(name)
