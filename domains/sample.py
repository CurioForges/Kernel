from demo import handler, run
import asyncio

@handler("ping", {
    "purpose": "Record a health probe and echo its payload",
    "version": 1,
    "messages": [{
        "message_type": "ping",
        "params_schema": {"const": {}},
        "data_schema": {"type": "object"},
        "result_schema": {"type": "object", "required": ["pong", "from", "received"],
                          "properties": {"pong": {"const": True}, "from": {"const": "sample_py"},
                                         "received": {"type": "object"}}},
        "example": {"params": {}, "data": {}, "result": {"pong": True, "from": "sample_py", "received": {}}},
    }],
})
async def on_ping(msg, call):
    call("log", context=msg.context, level="info", message="Received ping", fields={"source":msg.source_domain})
    await asyncio.to_thread(call, "storage_insert", context=msg.context, record_id="last_ping", category="health", data=msg.data)
    return {"pong": True, "from": "sample_py", "received": msg.data}


if __name__ == "__main__":
    asyncio.run(run("sample_py"))
