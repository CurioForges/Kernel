from demo import abi, handler, take, encode, Callback

client = take(abi.atelier_open(encode(dict(abi=1, domain="sample_py"))))

@handler(client, "ping", {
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
def on_ping(msg, scope):
    take(abi.atelier_log(scope, b"info", b"Received ping", encode({"source":msg.source_domain})))
    take(abi.atelier_storage(scope, b"StorageInsert", encode({"params":{"record_id":"last_ping", "category":"health"}, "data":msg.data})))
    return {"pong": True, "from": "sample_py", "received": msg.data}


try:
    take(abi.atelier_run(client, None, None, None))
finally:
    take(abi.atelier_close(client))
