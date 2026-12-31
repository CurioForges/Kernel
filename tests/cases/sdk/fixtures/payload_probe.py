"""Real SDK caller. Target counterparts are the strict-contract fixture processes."""
import asyncio
import time

from atelier_sdk import AtelierDomain

source = AtelierDomain("source")


@source.handler("probe", {
    "version": 1, "purpose": "Verify returned byte content and child identities",
    "messages": [{"message_type": "Probe", "params_schema": True, "data_schema": True,
                  "result_schema": True, "example": {"params": {}, "data": {}, "result": {}}}]
})
async def probe(msg):
    size, kind, fanout, concurrent = msg.data
    targets = ["fixture.scalar", "fixture.collision"][:fanout]
    payload = "a" * (size - 4) + "雪!"
    async def roundtrip(index):
        body = {"value": payload, "index": index}
        start = time.perf_counter()
        items = await source.fanout(targets, kind, {"marker": "雪"}, body, delivery="durable" if kind == "Durable" else "volatile")
        results = [item["ok"] for item in items]
        ids = [item["message_id"] for item in results]
        end = time.perf_counter()
        assert len(set(ids)) == len(ids) == len(targets)
        for child, target, response in zip(ids, targets, results):
            assert response["message_id"] == child and response["target"] == target
            assert response["status"] == "completed" and response["data"] == body
        return {"ids": ids, "total_ms": (end-start)*1000}
    return await asyncio.gather(*(roundtrip(i) for i in range(concurrent)))


asyncio.run(source.run_async())
