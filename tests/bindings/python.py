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

async def start(s, _):
    for name, op in facilities.items():
        awaitable = getattr(api, name+"_async")
        take(await awaitable(s,op,{"params":{"domain":"absent_direct_test"}} if name=="supervisor" else None))
    return None

async def exercise(s, msg):
    kind = msg["message_type"]
    if kind=="Catalog":
        return api.reply(await api.describe_async(s))
    if kind=="Finish":
        return api.reply(await api.shutdown_async(s))
    if kind=="Large":
        return msg["data"]
    if kind=="Fault":
        raise RuntimeError("binding exception test")
    if kind=="Ops":
        staging=take(await api.new_staging_file_async(s))
        assert not Path(staging).is_absolute()
        Path(staging).write_bytes(b"binding-c4")
        obj=take(await api.put_object_async(s,"binding-c4.bin",staging))
        ref=take(await api.file_reference_async(s,"binding-c4.bin",None))
        assert ref["access_path"]==obj["access_path"] and "physical_path" not in ref
        assert not Path(ref["access_path"]).is_absolute()
        assert Path(ref["access_path"]).read_bytes()==b"binding-c4"
        take(await api.storage_async(s,"StorageObjectDelete",{"params":{"virtual_path":"binding-c4.bin"}}))
        assert not Path(ref["access_path"]).exists()
        async def work(t,_):
            return api.reply(await api.log_async(t,"info","generated period",None))
        take(await api.period_async(s,"binding-period",work))
        event=asyncio.Event()
        outcomes=[]
        def done(_,data):
            outcomes.append(data)
            event.set()
        take(await api.begin_period_async(s,"binding-async-period",work,done))
        await asyncio.wait_for(event.wait(),10)
        assert "ok" in outcomes.pop(), outcomes
        event.clear()
        arrived, release=asyncio.Event(),asyncio.Event()
        async def chunk(_,value):
            assert value==7
            arrived.set()
            await release.wait()
        op=take(await api.begin_async(s,"direct_python.exercise","Flow",None,chunk,done))
        try:
            await asyncio.wait_for(arrived.wait(),10)
            assert take(await api.cancel_async(s,op))
            await asyncio.wait_for(event.wait(),10)
            assert outcomes[0]["error"]["status"]=="invocation_abandoned", outcomes
        finally:
            release.set()
        return {"verified":True}
    assert snapshot.is_set()
    if msg.get("result_mode")=="stream":
        take(await api.emit_async(s,7))
    if kind=="Plain":
        take(await api.log_async(s,"info","plain",None))
    # Native request and actual callback scope, not a local mock.
    return api.reply(await api.request_async(s,"order.echo","echo",None,None))

def changed(s,msg):
    if msg["kind"]=="snapshot_complete":
        snapshot.set()

def finish(s,msg):
    closed.set()

async def main():
    assert all(hasattr(api,name.removeprefix("atelier_")) for name in SIGNATURES)
    # Real native allocations, registration, concurrent close and callback release.
    for i in range(16):
        api.ok({"id":2**64-1}).free()
        h0=take(api.open({"abi":2,"domain":"binding_close_test"}))
        take(api.handler(h0,json.loads(os.environ["DIRECT_HANDLER"]),exercise))
        results=await asyncio.gather(api.close_async(h0),api.close_async(h0))
        assert sum("ok" in x for x in results)==1, results
        assert not api._pins and not api._handles, "callback pin remained after all calls and close"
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
