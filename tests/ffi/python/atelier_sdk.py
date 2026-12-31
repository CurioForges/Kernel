"""ctypes conversions for the existing Python test inputs. No local event pump."""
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
class DomainRequestError(Exception):
    def __init__(self, status, data=None, message_id=None):
        super().__init__(status)
        self.status = status
        self.data = data
        self.message_id = message_id


class DomainExecutionFailed(Exception):
    def __init__(self, payload):
        super().__init__(str(payload))
        self.payload = payload


name = {"win32":"atelier_client.dll","darwin":"libatelier_client.dylib"}.get(sys.platform,"libatelier_client.so")
lib = c.CDLL(os.environ.get("ATELIER_CLIENT", str(root / "target/debug" / name)))
assert lib.atelier_version() >> 16 == 2
U, S, P = c.c_uint64, c.c_char_p, c.c_void_p
Callback = c.CFUNCTYPE(P,U,S)
for key, args in {
    "open":[S], "handler":[U,S,P], "on":[U,S,P], "run":[U,S,P,P], "shutdown":[U], "close":[U],
    "ok":[S], "fail":[S], "defer":[], "finish":[U,P], "capture":[U], "release":[U],
    "begin":[U,S,S,S,P,P], "cancel":[U,U], "begin_period":[U,S,P,P], "log":[U,S,S,S],
    "request":[U,S,S,S,P], "fanout":[U,S,S,S], "stats":[U], "bindings":[U], "emit":[U,S],
    "wait_cancelled":[U],
    **{k:[U,S,S] for k in "registry storage logger telemetry notify runtime observer events supervisor".split()}
}.items():
    fn = getattr(lib, "atelier_" + key)
    fn.argtypes, fn.restype = args, P
lib.atelier_free.argtypes,lib.atelier_free.restype = [P],None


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


def failure(error):
    if isinstance(error, DomainExecutionFailed):
        try:
            return lib.atelier_fail(encode(error.payload))
        except Exception as encoding:
            error = encoding
    try:
        reason = str(error)
    except Exception:
        reason = "could not format exception"
    return lib.atelier_fail(encode(dict(error="handler_exception", reason=reason.encode("utf8","backslashreplace").decode())))


class AtelierDomain:
    def __init__(self, domain):
        self.domain = domain
        self.handle = take(lib.atelier_open(encode(dict(abi=2,domain=domain))))
        self.scope = contextvars.ContextVar("scope", default=self.handle)
        self.pins = []
        self.logger = SimpleNamespace(**{
            level: lambda message, level=level, **fields: take(lib.atelier_log(
                self.scope.get(),level.encode(),message.encode(),encode(fields)))
            for level in ("info","debug","warn","error")})

    def pin(self, fn):
        ptr = Callback(fn)
        self.pins.append(ptr)
        return ptr

    def callback(self, fn, *, handler=False, hook=False):
        if not fn:
            return None

        async def run(scope, data):
            self.scope.set(scope)
            try:
                if handler:
                    session = data.get("session", {})
                    data = SimpleNamespace(**data, session_id=session.get("session_id"),
                        opening=session.get("opening",False),
                        wait_cancelled=lambda: asyncio.to_thread(lambda: take(lib.atelier_wait_cancelled(scope))))
                value = fn() if hook else fn(data)
                if inspect.isawaitable(value):
                    value = await value
                output = lib.atelier_ok(encode(value))
            except (Exception, asyncio.CancelledError) as error:
                output = failure(error)
            take(lib.atelier_finish(scope, output))

        def enter(scope, data):
            asyncio.run_coroutine_threadsafe(run(scope, json.loads(data)), self.loop)
            return lib.atelier_defer()
        return self.pin(enter)

    def handler(self, name, contract):
        def register(fn):
            definition = dict(contract,name=name) if isinstance(contract,dict) else contract
            take(lib.atelier_handler(self.handle,encode(definition),self.callback(fn,handler=True)))
            return fn
        return register

    async def run_async(self, *, on_start=None, on_close=None, storage_associations=None):
        self.loop = asyncio.get_running_loop()
        options = encode(dict(storage_associations=storage_associations))
        try:
            take(await asyncio.to_thread(lib.atelier_run, self.handle, options,
                 self.callback(on_start,hook=True), self.callback(on_close,hook=True)))
        finally:
            take(await asyncio.to_thread(lib.atelier_close,self.handle))

    def shutdown(self):
        take(lib.atelier_shutdown(self.handle))

    def capture_context(self):
        captured = take(lib.atelier_capture(self.scope.get()))

        @contextlib.asynccontextmanager
        async def scope():
            token = self.scope.set(captured)
            try:
                yield
            finally:
                self.scope.reset(token)
                take(lib.atelier_release(captured))
        return scope()

    def completion(self, future):
        def complete(_, data):
            def settle():
                if future.done():
                    return
                try:
                    future.set_result(unwrap(json.loads(data)))
                except Exception as e:
                    future.set_exception(e)
            self.loop.call_soon_threadsafe(settle)
        return self.pin(complete)

    @contextlib.asynccontextmanager
    async def period(self, name):
        started, done = self.loop.create_future(), self.loop.create_future()

        def enter(s, _):
            self.loop.call_soon_threadsafe(started.set_result, s)
            return lib.atelier_defer()
        scope = self.scope.get()
        job = take(lib.atelier_begin_period(scope,name.encode(),self.pin(enter),self.completion(done)))
        await asyncio.wait((started,done), return_when=asyncio.FIRST_COMPLETED)
        if done.done():
            raise RuntimeError(str(done.exception()))
        key = started.result()
        token = self.scope.set(key)
        try:
            yield
        except asyncio.CancelledError:
            take(lib.atelier_cancel(scope,job))
            with contextlib.suppress(DomainRequestError):
                await done
            raise
        except Exception as e:
            take(lib.atelier_finish(key, failure(e)))
            with contextlib.suppress(DomainRequestError):
                await done
            raise
        else:
            take(lib.atelier_finish(key,None))
            await done
        finally:
            self.scope.reset(token)

    @property
    def bindings(self):
        return take(lib.atelier_bindings(self.handle))

    def stats(self):
        return take(lib.atelier_stats(self.handle))

    async def get_object(self, virtual_path, owner=None):
        return (await self.request("kernel.storage","StorageObjectGet",dict(virtual_path=virtual_path,owner=owner)))["data"]

    async def delete_object(self, virtual_path, owner=None):
        return (await self.request("kernel.storage","StorageObjectDelete",dict(virtual_path=virtual_path,owner=owner)))["data"]

    async def list_objects(self, owner=None):
        return (await self.request("kernel.storage","StorageObjectList",dict(owner=owner)))["data"]

    async def request(self, target, message_type, params=None, data={}, *, session=None, on_chunk=None, timeout=None):
        body = dict(params=params or {},data=data)
        if session:
            body["session"] = session
        if timeout is not None:
            body["timeout_ms"] = int(timeout*1000)
        future = self.loop.create_future()
        scope = self.scope.get()
        job = take(lib.atelier_begin(scope,target.encode(),message_type.encode(),encode(body),
                   self.callback(on_chunk),self.completion(future)))
        try:
            return await future
        except asyncio.CancelledError:
            take(lib.atelier_cancel(scope,job))
            raise

    async def fanout(self, targets, message_type, params, data, timeout=None, *, delivery="durable"):
        items = take(await asyncio.to_thread(lib.atelier_fanout,self.scope.get(),encode(targets),
                     message_type.encode(),encode(dict(params=params,data=data,delivery=delivery,
                                                        timeout_ms=int(timeout*1000) if timeout else None))))
        return items

    def open_session(self, target, message_type, params=None, data={}):
        return self.request(target,message_type,params,data,session={"operation":"open"})

    def close_session(self, target, session_id):
        return self.request(target,"SessionClose",session={"operation":"close","session_id":session_id})

    async def emit_stream(self, message_id, data):
        try:
            take(await asyncio.to_thread(lib.atelier_emit,self.scope.get(),encode(data)))
        except DomainRequestError as e:
            raise DomainExecutionFailed(e.data) from e

    async def facility(self, fn, kind, params=None, data=None):
        body = {"params":params or {}}
        if data is not None:
            body["data"] = data
        return take(await asyncio.to_thread(fn,self.scope.get(),kind.encode(),encode(body)))

    def notify(self, level, message, title="", details=None):
        return self.facility(lib.atelier_notify,title or "Notification",dict(level=level,severity=level),
                             dict(title=title,message=message,details=details or {}))

    def storage_insert(self, record_id, category, data, upsert=True, **kw):
        return self.facility(lib.atelier_storage,"StorageInsert",dict(record_id=record_id,category=category,upsert=upsert,**kw),data)

    def storage_update(self, record_id, data, patch=True, **kw):
        return self.facility(lib.atelier_storage,"StorageUpdate",dict(record_id=record_id,patch=patch,**kw),data)

    def storage_delete(self, record_id=None, category=None):
        return self.facility(lib.atelier_storage,"StorageDelete",{k:v for k,v in dict(record_id=record_id,category=category).items() if v is not None})

    def storage_association_query(self, group_id=None):
        return self.facility(lib.atelier_storage,"StorageAssociationQuery",dict(group_id=group_id) if group_id else {})

    async def storage_query(self, **params):
        return await self.facility(lib.atelier_storage,"StorageQuery",params)

    def __getattr__(self, name):
        verb, _, key = name.partition("_")
        if verb == "on":
            return lambda fn: take(lib.atelier_on(self.handle,key.encode(),self.callback(fn)))
        if verb == "supervisor":
            return lambda domain, **kw: self.facility(lib.atelier_supervisor,key.title()+"Domain",dict(domain=domain,**kw))
        if verb in ("query","subscribe","unsubscribe"):
            facility = {"domain_events":"events","handlers":"registry","progress":"logger","logs":"logger"}.get(key,key)
            kind = "".join(part.title() for part in name.split("_"))
            return lambda **kw: self.facility(getattr(lib,"atelier_"+facility),kind,kw)
        raise AttributeError(name)
