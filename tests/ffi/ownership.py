"""Resolve the generated header and exercise direct calls against a native library."""
from concurrent.futures import ThreadPoolExecutor
import ctypes as c
import hashlib
import json
from pathlib import Path
import platform
import re
import sys
import threading

path = Path(sys.argv[1]).resolve()
header = Path(sys.argv[2]) if len(sys.argv)>2 else path.parent/"include/atelier.h"
lib = c.CDLL(str(path))
U,S,P = c.c_uint64,c.c_char_p,c.c_void_p
for name,args in {"open":[S],"stats":[U],"bindings":[U],"close":[U],"capture":[U],"release":[U],
                  "ok":[S],"fail":[S],"finish":[U,P],"request":[U,S,S,S,P]}.items():
    fn = getattr(lib,"atelier_"+name)
    fn.argtypes,fn.restype = args,P
lib.atelier_free.argtypes,lib.atelier_free.restype = [P],None


def take(ptr):
    assert ptr
    try:
        return json.loads(c.string_at(ptr))
    finally:
        lib.atelier_free(ptr)


print(platform.platform(),platform.machine(),path.name,hashlib.sha256(path.read_bytes()).hexdigest())
assert lib.atelier_version() == 0x20000
symbols = re.findall(r"(atelier_\w+)\(",header.read_text())
for symbol in symbols:
    getattr(lib,symbol)
print(f"ABI 2.0: resolved {len(symbols)} native functions")
lib.atelier_free(None)
for bad in [None,b'{',b'\xff',b'{"abi":1,"domain":"other"}']:
    assert take(lib.atelier_open(bad))["error"]["status"] == "invalid_request"
with ThreadPoolExecutor(8) as workers:
    for _ in range(32):
        h = take(lib.atelier_open(b'{"abi":2,"domain":"local"}'))["ok"]
        assert take(lib.atelier_request(h,None,b"test",None,None))["error"]["status"] == "invalid_request"
        ref = take(lib.atelier_capture(h))["ok"]
        assert take(lib.atelier_release(ref)) == {"ok":True}
        assert take(lib.atelier_stats(ref))["error"]["status"] == "client_closed"
        assert take(lib.atelier_finish(ref,lib.atelier_fail(b"42"))) == {"ok":False}
        output = lib.atelier_stats(h)
        barrier = threading.Barrier(9)

        def read(client):
            barrier.wait()
            return take(lib.atelier_stats(client))

        calls = [workers.submit(read,h) for _ in range(8)]
        barrier.wait()
        assert take(lib.atelier_close(h)) == {"ok":None}
        assert take(output)["ok"]["pending"] == 0
        for call in calls:
            result = call.result(timeout=5)
            assert result["ok"]["pending"] == 0 if "ok" in result else result["error"]["status"] == "client_closed"
        assert take(lib.atelier_close(h))["error"]["status"] == "client_closed"
        assert take(lib.atelier_stats(h))["error"]["status"] == "client_closed"
print("ABI 2: invalid inputs, stale scopes, 32 lifetimes, 256 reads racing close and retained outputs passed")
