"""Session peer for the three externally compiled callers."""
import asyncio
from atelier_sdk import AtelierDomain

peer = AtelierDomain("peer")
sessions = set()


@peer.handler("values", {
    "purpose": "Return two ordered credits to a native consumer",
    "version": 1,
    "messages": [{
        "message_type": kind, "interaction_mode": "session",
        "params_schema": {"const": {}}, "data_schema": {"const": {}},
        "result_schema": {"const": 2},
        "example": {"params": {}, "data": {}, "result": 2, **({"chunk": 7} if stream else {})},
        **({"result_mode": "stream", "chunk_schema": {"type": "integer"}} if stream else {}),
    } for kind, stream in [("Open", False), ("Values", True)]],
})
async def values(msg):
    if msg.opening:
        sessions.add(msg.session_id)
    else:
        assert msg.session_id in sessions
        for value in [7, 9]:
            await peer.emit_stream(msg.message_id, value)
    return 2


def changed(event):
    if event.get("event_type") == "SessionDestroyed":
        sessions.discard(event["object"]["id"])


peer.on_domain_event(changed)
asyncio.run(peer.run_async(on_start=peer.subscribe_domain_events))
