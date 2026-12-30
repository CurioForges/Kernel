import asyncio
import json
import os
import sys
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parents[2] / "target/generated-bindings/python"))
from atelier import Binding, SIGNATURES

api = Binding()
snapshot = asyncio.Event()
closed = asyncio.Event()
facilities = dict(registry="QueryHandlers",storage="StorageQuery",logger="QueryProgress",
                  telemetry="SubscribeTelemetry",notify="SubscribeNotify",runtime="QueryRuntime",
                  observer="SubscribeObserver",events="SubscribeDomainEvents",supervisor="StopDomain")
def take(e):
    assert "ok" in e, e
    return e["ok"]

def result(e):
    return api.ok(e["ok"]) if "ok" in e else api.fail(e["error"])

async def start(s, _):
    for name, op in facilities.items():
        awaitable = getattr(api, name+"_async")
        take(await awaitable(s,op,{"params":{"domain":"absent_direct_test"}} if name=="supervisor" else None))
    return None

async def exercise(s, msg):
    kind = msg["message_type"]
    if kind=="Catalog":
        return result(await api.describe_async(s))
    if kind=="Finish":
        return result(await api.shutdown_async(s))
    assert snapshot.is_set()
    if msg.get("result_mode")=="stream":
        take(await api.emit_async(s,7))
    # Native request and actual callback scope, not a local mock.
    return result(await api.request_async(s,"order.echo","echo",None,None))

def changed(s,msg):
    if msg["kind"]=="snapshot_complete":
        snapshot.set()

def finish(s,msg):
    closed.set()

async def main():
    assert all(hasattr(api,name.removeprefix("atelier_")) for name in SIGNATURES)
    h=take(api.open(json.loads(os.environ["DIRECT_OPEN"])))
    take(api.handler(h,json.loads(os.environ["DIRECT_HANDLER"]),exercise))
    take(api.on(h,"domain_event",changed))
    e=await api.run_async(h,None,start,finish)
    take(await api.close_async(h))
    if e.get("error",{}).get("status")=="transport_closed":
        return
    take(e)
    assert closed.is_set()
    Path(os.environ["DIRECT_FINISHED"]).touch()

asyncio.run(main())
