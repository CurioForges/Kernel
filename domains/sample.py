from atelier import Binding

api = Binding()


def take(reply):
    if "error" in reply:
        raise RuntimeError(reply["error"])
    return reply["ok"]


client = take(api.open({"abi": 2, "domain": "sample_py"}))

contract = {
    "name": "ping",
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
}


def on_ping(scope, msg):
    take(api.log(scope, "info", "Received ping", {"source": msg["source_domain"]}))
    take(api.storage(scope, "StorageInsert", {
        "params": {"record_id": "last_ping", "category": "health"}, "data": msg["data"]
    }))
    return {"pong": True, "from": "sample_py", "received": msg["data"]}


try:
    take(api.handler(client, contract, on_ping))
    take(api.run(client))
finally:
    take(api.close(client))
