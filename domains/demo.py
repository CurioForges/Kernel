"""ctypes declarations for the example domains."""
import ctypes as c
import json
import os
import sys
from pathlib import Path
from types import SimpleNamespace

name = {"win32": "atelier_client.dll", "darwin": "libatelier_client.dylib"}.get(sys.platform, "libatelier_client.so")
library = os.environ.get("ATELIER_CLIENT") or str(Path(__file__).resolve().parents[1] / "target/debug/deps" / name)
abi = c.CDLL(library)
if abi.atelier_version() >> 16 != 1:
    raise RuntimeError("Expected Atelier ABI 1")
U, S, P = c.c_uint64, c.c_char_p, c.c_void_p
Callback = c.CFUNCTYPE(P, U, S)
for symbol, args in {
    "open":[S], "handler":[U,S,Callback], "run":[U,S,P,P], "close":[U],
    "ok":[S], "fail":[S], "log":[U,S,S,S], "storage":[U,S,S],
    "request":[U,S,S,S,P], "fanout":[U,S,S,S],
}.items():
    fn = getattr(abi, "atelier_" + symbol)
    fn.argtypes, fn.restype = args, P
abi.atelier_free.argtypes, abi.atelier_free.restype = [P], None


def encode(value):
    return json.dumps(value, allow_nan=False).encode()


def take(p):
    if not p:
        raise RuntimeError("native panic")
    try:
        result = json.loads(c.string_at(p))
    finally:
        abi.atelier_free(p)
    if "error" in result:
        raise RuntimeError(result["error"])
    return result["ok"]


def handler(client, name, definition):
    def bind(fn):
        @Callback
        def callback(scope, data):
            try:
                return abi.atelier_ok(encode(fn(SimpleNamespace(**json.loads(data)), scope)))
            except Exception as error:
                return abi.atelier_fail(encode({"error": "handler_exception", "reason": str(error)}))
        take(abi.atelier_handler(client, encode(dict(definition, name=name)), callback))
        return callback  # The decorated module variable retains the ctypes pointer.
    return bind
