"""A small SDK domain for the isolated Agent Skill walkthrough."""

import asyncio
import sys

from atelier_sdk import AtelierDomain


domain = AtelierDomain("skill_demo")
label = sys.argv[1] if len(sys.argv) > 1 else "v1"


@domain.handler("relay", {
    "purpose": "Echo text through the generated sample domain and identify the serving version",
    "version": 1,
    "messages": [{
        "message_type": "relay",
        "params_schema": {"const": {}},
        "data_schema": {
            "type": "object",
            "required": ["text"],
            "properties": {"text": {"type": "string"}},
        },
        "result_schema": {
            "type": "object",
            "required": ["echo", "version"],
            "properties": {"echo": {"type": "string"}, "version": {"type": "string"}},
        },
        "example": {
            "params": {},
            "data": {"text": "hello"},
            "result": {"echo": "hello", "version": "v1"},
        },
    }],
})
async def relay(message):
    receipt = await domain.request("sample_py.ping", "ping", {}, message.data)
    return {"echo": receipt["data"]["received"]["text"], "version": label}


async def start():
    if label == "broken":
        raise RuntimeError("intentional demo startup failure")


if __name__ == "__main__":
    asyncio.run(domain.run_async(on_start=start))
