"""A real generated-binding domain for the Agent Skill walkthrough."""
import sys
from atelier import Binding

api = Binding()
label = sys.argv[1] if len(sys.argv) > 1 else "v1"

def take(reply):
    if "error" in reply:
        raise RuntimeError(reply["error"])
    return reply["ok"]

def relay(scope, message):
    receipt = take(api.request(scope, "sample_py.ping", "ping",
                               {"data": message["data"]}, None))
    take(api.log(scope, "info", "Skill relay completed", {"version": label}))
    return {"echo": receipt["data"]["received"]["text"], "version": label}

def start(scope, _):
    if label == "broken":
        raise RuntimeError("intentional demo startup failure")

contract = {
    "name": "relay", "purpose": "Echo via a registered neighboring domain",
    "version": 1, "messages": [{
        "message_type": "relay",
        "interaction_mode": "ordinary", "result_mode": "single",
        "params_schema": {"const": {}},
        "data_schema": {"type": "object", "required": ["text"],
                        "properties": {"text": {"type": "string"}}},
        "result_schema": {"type": "object", "required": ["echo", "version"],
                          "properties": {"echo": {"type": "string"},
                                         "version": {"type": "string"}}},
        "example": {"params": {}, "data": {"text": "hello"},
                    "result": {"echo": "hello", "version": "v1"}},
    }],
}

if __name__ == "__main__":
    handle = take(api.open({"abi": 2, "domain": "skill_demo"}))
    take(api.handler(handle, contract, relay))
    try:
        take(api.run(handle, None, start, None))
    finally:
        take(api.close(handle))
