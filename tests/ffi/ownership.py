"""Exercise the actual exported surface, including concurrent teardown."""
from concurrent.futures import ThreadPoolExecutor
import ctypes as c
import json
import platform
import re
from pathlib import Path
import sys
import hashlib
import threading

path = Path(sys.argv[1]).resolve()
lib = c.CDLL(str(path))
for f, args in [(lib.atelier_open, [c.c_char_p]), (lib.atelier_call, [c.c_uint64, c.c_char_p]),
                (lib.atelier_next, [c.c_uint64]), (lib.atelier_close, [c.c_uint64])]:
    f.argtypes, f.restype = args, c.c_void_p
lib.atelier_free.argtypes, lib.atelier_free.restype = [c.c_void_p], None


def take(ptr):
    assert ptr
    try:
        return json.loads(c.string_at(ptr))
    finally:
        lib.atelier_free(ptr)


print(platform.platform(), platform.machine(), path.name, hashlib.sha256(path.read_bytes()).hexdigest())
assert lib.atelier_version() == 0x10001
header = path.parent / "include/atelier.h"
symbols = re.findall(r"(atelier_\w+)\(", header.read_text())
for symbol in symbols:
    getattr(lib, symbol)
print(f"ABI 1.1: resolved {len(symbols)} declarations from the unpacked header")
lib.atelier_free(None)
for bad in [None, b'{', b'\xff', b'{"abi":2,"domain":"other"}']:
    assert take(lib.atelier_open(bad))["error"]["status"] == "invalid_request"
config = b'{"abi":1,"domain":"local"}'
with ThreadPoolExecutor(10) as workers:
    for _ in range(32):
        h = take(lib.atelier_open(config))["ok"]
        assert take(lib.atelier_call(h,b'{"op":"absent"}'))["error"]["status"] == "invalid_request"
        job = take(lib.atelier_call(h,b'{"op":"stats","async":true}'))["ok"]
        event = take(lib.atelier_next(h))["ok"]
        assert event["id"] == job and event["data"]["ok"]["results"] == 0
        output = lib.atelier_call(h, b'{"op":"stats"}')
        barrier = threading.Barrier(9)

        def wait_for_event(client):
            barrier.wait()
            return take(lib.atelier_next(client))

        calls = [workers.submit(wait_for_event,h) for _ in range(8)]
        barrier.wait()
        assert take(lib.atelier_close(h)) == {"ok":None}
        assert take(output)["ok"]["pending"] == 0
        for call in calls:
            assert call.result(timeout=5)["error"]["status"] == "client_closed"
        assert take(lib.atelier_close(h))["error"]["status"] == "client_closed"
        assert take(lib.atelier_call(h,b'{"op":"stats"}'))["error"]["status"] == "client_closed"
print("ABI 1: invalid inputs, async results, 32 lifetimes, 256 racing waits and retained outputs passed")
