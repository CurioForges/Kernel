"""Two genuine domains for the Agent Skill troubleshooting exercise."""
import sys
from atelier import Binding

api = Binding()
domain, label = sys.argv[1:3]


def take(reply):
    if "error" in reply:
        raise RuntimeError(reply["error"])
    return reply["ok"]


def worker(scope, message):
    task = message["data"]
    take(api.log(scope, "info", f"Worker accepted task {task['task_id']}"))
    if label == "v1":
        take(api.log(scope, "error", f"Worker formatter v1 rejects valid text for task {task['task_id']}"))
        raise RuntimeError("intentional worker formatter defect")
    return {"echo": task["text"], "version": label}


def relay(scope, message):
    task = message["data"]
    take(api.log(scope, "info", f"Task {task['task_id']} started, root {message['message_id']}"))
    reply = api.request(scope, "skill_worker.format", "format", {"data": task}, None)
    # Business task correlation: preserve the actual native identity, including errors.
    if "error" in reply:
        error = reply["error"]
        take(api.log(scope, "error", f"Task {task['task_id']} child {error.get('message_id')} failed: {error['status']}"))
        raise RuntimeError(error)
    receipt = reply["ok"]
    take(api.log(scope, "info", f"Task {task['task_id']} child {receipt['message_id']} completed"))
    return receipt["data"]


def start(scope, _):
    if label == "broken":
        raise RuntimeError("intentional candidate startup failure")


name, callback = ("format", worker) if domain == "skill_worker" else ("relay", relay)
contract = {
    "name": name, "purpose": "Format a task or relay to the formatter",
    "version": 1, "messages": [{
        "message_type": name,
        "interaction_mode": "ordinary", "result_mode": "single",
        "params_schema": {"const": {}},
        "data_schema": {"type": "object", "required": ["task_id", "text"],
                        "properties": {"task_id": {"type": "string"}, "text": {"type": "string"}}},
        "result_schema": {"type": "object", "required": ["echo", "version"],
                          "properties": {"echo": {"type": "string"}, "version": {"type": "string"}}},
        "example": {"params": {}, "data": {"task_id": "demo", "text": "hello"},
                    "result": {"echo": "hello", "version": "v2"}},
    }],
}

if __name__ == "__main__":
    handle = take(api.open({"abi": 2, "domain": domain}))
    take(api.handler(handle, contract, callback))
    try:
        take(api.run(handle, None, start, None))
    finally:
        take(api.close(handle))


