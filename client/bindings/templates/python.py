"""Atelier native ABI binding. Transport and business contracts live in Rust."""
import asyncio
import ctypes as c
import inspect
import json
import os
import sys
import threading
from pathlib import Path

# @GENERATED_SIGNATURES@

_TYPES = {"uint32_t": c.c_uint32, "uint64_t": c.c_uint64,
          "const char *": c.c_char_p, "char *": c.c_void_p,
          "atelier_callback": c.c_void_p, "void": None}
Callback = c.CFUNCTYPE(c.c_void_p, c.c_uint64, c.c_char_p)


def _json(value):
    return json.dumps(value, ensure_ascii=False, allow_nan=False).encode("utf-8")


def _text(value):
    if not isinstance(value, str) or "\0" in value:
        raise ValueError("expected NUL-free text")
    return value.encode("utf-8")


class Owned:
    """One native allocation; explicit transfer or free exactly once."""
    def __init__(self, api, ptr):
        self.api, self.ptr = api, ptr
        if not ptr:
            raise RuntimeError("Atelier ABI returned NULL")

    def transfer(self, api):
        if self.api is not api or not self.ptr:
            raise ValueError("invalid or already consumed owned result")
        p, self.ptr = self.ptr, None
        return p

    def free(self):
        if self.ptr:
            self.api.raw.atelier_free(self.transfer(self.api))

    def __del__(self):
        self.free()


class Binding:
    """Direct API. Return full native envelopes; callback functions receive (scope, value).

    One instance may open several handles. Keep callbacks alive through all native
    calls and close, per ABI rule; use close_async for asyncio applications.
    """
    def __init__(self, library=None):
        name = {"win32": "atelier_client.dll", "darwin": "libatelier_client.dylib"}.get(sys.platform, "libatelier_client.so")
        path = library or os.environ.get("ATELIER_CLIENT") or Path(__file__).resolve().parents[2] / name
        self.raw = c.CDLL(str(path))
        self.raw.atelier_version.argtypes, self.raw.atelier_version.restype = [], c.c_uint32
        if self.raw.atelier_version() >> 16 != ABI_MAJOR:
            raise RuntimeError("Atelier ABI major version mismatch")
        for name, spec in SIGNATURES.items():
            fn = getattr(self.raw, name)
            fn.argtypes = [_TYPES[p["type"]] for p in spec["params"]]
            fn.restype = _TYPES[spec["return"]]
        self._pins, self._handles, self._tasks = {}, set(), set()
        self._state_lock = threading.RLock()
        self._active_calls = 0
        self._closed_handle = False
        self._loop = None

    def _take(self, ptr):
        if not ptr:
            raise RuntimeError("Atelier ABI returned NULL")
        try:
            return json.loads(c.string_at(ptr))
        finally:
            self.raw.atelier_free(ptr)

    def _failure(self, error):
        try:
            reason = str(error).encode("utf-8", "backslashreplace").decode()
        except BaseException:
            reason = "unprintable exception"
        return self.raw.atelier_fail(_json({"error": "handler_exception", "reason": reason}))

    def _result(self, value):
        if isinstance(value, Owned):
            return value.transfer(self)
        if value is None:
            return None
        return self.raw.atelier_ok(_json(value))

    def reply(self, envelope):
        """Convert a decoded native envelope back to an owned callback result."""
        if "ok" in envelope:
            return self.ok(envelope["ok"])
        if "error" in envelope:
            return self.fail(envelope["error"])
        raise ValueError("not a native result envelope")

    def callback(self, fn):
        """Return a pinned native callback. Reuse it for repeated operations."""
        if fn is None:
            return None
        with self._state_lock:
            # Key by identity, including unhashable callable objects.
            entry = self._pins.get(id(fn))
            if entry is not None:
                return entry[1]
            if isinstance(fn, Callback):
                self._pins[id(fn)] = (fn, fn)
                return fn
        def enter(scope, data):
            try:
                payload = json.loads(data)
                if self._loop is not None:
                    # Copy borrowed bytes before callback returns. Finish on asyncio loop.
                    async def run():
                        try:
                            result = fn(scope, payload)
                            if inspect.isawaitable(result):
                                result = await result
                            out = self._result(result)
                        except BaseException as err:
                            out = self._failure(err)
                        self._take(self.raw.atelier_finish(scope, out))
                    def schedule():
                        task = self._loop.create_task(run())
                        with self._state_lock:
                            self._tasks.add(task)
                        def finished(task):
                            with self._state_lock:
                                self._tasks.discard(task)
                                self._release_if_quiescent()
                        task.add_done_callback(finished)
                    marker = self.raw.atelier_defer()
                    try:
                        self._loop.call_soon_threadsafe(schedule)
                    except BaseException:
                        self.raw.atelier_free(marker)
                        raise
                    return marker
                value = fn(scope, payload)
                if inspect.isawaitable(value):
                    if inspect.iscoroutine(value):
                        value.close()
                    raise RuntimeError("async callbacks require run_async / async ABI calls")
                return self._result(value)
            except BaseException as error:
                return self._failure(error)
        cb = Callback(enter)
        with self._state_lock:
            return self._pins.setdefault(id(fn), (fn, cb))[1]

    def _arg(self, spec, value):
        if value is None and spec["nullable"]:
            return None
        enc = spec["encoding"]
        if enc == "integer":
            if not isinstance(value, int) or not 0 <= value < 1 << (64 if spec["type"] == "uint64_t" else 32):
                raise ValueError("out-of-range ABI integer")
            return value
        if enc == "json":
            return _json(value)
        if enc == "text":
            return _text(value)
        if enc == "callback":
            fn = self.callback(value)
            if fn is None and not spec["nullable"]:
                raise ValueError("required callback")
            return c.cast(fn, c.c_void_p) if fn else None
        if enc == "owned" and isinstance(value, Owned):
            return value.transfer(self)
        raise TypeError("expected owned native output")

    def _call(self, name, values):
        with self._state_lock:
            self._active_calls += 1
        try:
            return self._invoke(name, values)
        finally:
            with self._state_lock:
                self._active_calls -= 1
                self._release_if_quiescent()

    def _release_if_quiescent(self):
        # Called under the state lock; no native call is made while locked.
        if self._closed_handle and not self._active_calls and not self._handles and not self._tasks:
            self._pins.clear()
            self._loop = None
            self._closed_handle = False

    def _invoke(self, name, values):
        spec = SIGNATURES[name]
        if len(values) != len(spec["params"]):
            raise TypeError(name)
        args = [self._arg(p, v) for p, v in zip(spec["params"], values)]
        result = getattr(self.raw, name)(*args)
        if spec["ownership"] == "callback_result":
            return Owned(self, result)
        if spec["ownership"] != "owned_envelope":
            return result
        envelope = self._take(result)
        if "ok" in envelope:
            with self._state_lock:
                if name == "atelier_open":
                    self._handles.add(envelope["ok"])
                elif name == "atelier_close":
                    self._handles.discard(values[0])
                    self._closed_handle = True
        return envelope

    async def _async(self, name, values):
        loop = asyncio.get_running_loop()
        if self._loop is not None and self._loop is not loop:
            raise RuntimeError("one asyncio loop per binding")
        self._loop = loop
        return await asyncio.to_thread(self._call, name, values)

# @GENERATED_METHODS@