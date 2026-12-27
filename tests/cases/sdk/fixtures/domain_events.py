import asyncio
import json
import os
import sys
from pathlib import Path

from atelier_sdk import AtelierDomain

prefix, domain, mode = sys.argv[1:]
app = AtelierDomain(domain)
contract = {
    "purpose": "Exercise the SDK in an isolated managed process",
    "version": 1,
    "messages": [
        {
            "message_type": "Fixture",
            "params_schema": {"const": {}},
            "data_schema": {"type": "object"},
            "result_schema": {"type": "object"},
            "example": {"params": {}, "data": {"op": "ping"}, "result": {"mode": mode}},
        }
    ],
}


async def gate(suffix):
    while not Path(prefix + suffix).is_file():
        await asyncio.sleep(0.01)


def record(suffix, payload):
    with open(prefix + suffix, "a", encoding="utf8") as file:
        file.write(json.dumps(payload) + "\n")


@app.on_domain_event
def receive(event):
    record(".events", event)

    async def complete():
        if mode == "initial" and event["kind"] == "snapshot_complete":
            await gate(".release")
        if event["kind"] == "change":
            await app.request("kernel.runtime", "QueryRuntime", {"domain": domain}, {})
        record(".done", event["sequence"])

    return complete()


@app.handler("fixture", contract)
async def fixture(message):
    op = message.data["op"]
    if op == "subscribe":
        return await app.subscribe_domain_events()
    if op == "unsubscribe":
        return await app.unsubscribe_domain_events()
    if op == "fault":
        os._exit(23)
    return {"mode": mode}


async def serve(reader, writer):
    try:
        while (line := await reader.readline()) and line != b"close\n":
            writer.write((mode + "\n").encode())
            await writer.drain()
    finally:
        writer.close()


async def start():
    for address in app.bindings.values():
        await asyncio.start_server(serve, address["host"], address["port"])
    one = await app.subscribe_domain_events()
    two = await app.subscribe_domain_events()
    if mode == "unsubscribe":
        await app.unsubscribe_domain_events()
    Path(prefix + ".ready").write_text(json.dumps([one, two]), encoding="utf8")
    await gate(".go")
    if mode == "reject":
        raise RuntimeError("fixture rejected readiness")


asyncio.run(app.run_async(on_start=start))
