"""Local event loop for the example domains."""
import asyncio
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
for fn, args in [(abi.atelier_open, [c.c_char_p]), (abi.atelier_call, [c.c_uint64, c.c_char_p]),
                 (abi.atelier_next, [c.c_uint64]), (abi.atelier_close, [c.c_uint64])]:
    fn.argtypes, fn.restype = args, c.c_void_p
abi.atelier_free.argtypes, abi.atelier_free.restype = [c.c_void_p], None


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


contracts, handlers = [], {}


def handler(name, definition):
    contracts.append(dict(definition, name=name))

    def register(fn):
        handlers[name] = fn
        return fn
    return register


async def run(domain, worker=None):
    config = dict(abi=1, domain=domain, handlers=contracts)
    client = take(abi.atelier_open(json.dumps(config).encode()))

    def call(op, **args):
        return take(abi.atelier_call(client, json.dumps(dict(args, op=op)).encode()))

    async def handle(event):
        message = SimpleNamespace(**event["data"])
        message.context = event["id"]
        try:
            value = handlers[message.target.split(".", 1)[1]](message, call)
            if asyncio.iscoroutine(value):
                value = await value
            call("reply", id=event["id"], data=value)
        except Exception as error:
            call("reply", id=event["id"], failure={"error": str(error)})

    task = None
    try:
        call("run", **{"async": True, "start": bool(worker)})
        while True:
            event = take(await asyncio.to_thread(abi.atelier_next, client))
            if event["event"] == "result":
                if "error" in event["data"]:
                    raise RuntimeError(event["data"]["error"])
                break
            if event["event"] == "start":
                task = asyncio.create_task(worker(call))
                call("reply", id=event["id"])
            else:
                asyncio.create_task(handle(event))
    finally:
        if task:
            task.cancel()
            await asyncio.gather(task, return_exceptions=True)
        take(abi.atelier_close(client))
