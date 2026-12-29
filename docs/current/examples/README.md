# Examples

For agent-driven discovery, a local call and a domain added through the Python SDK, see the [Agent Skill walkthrough](../operations/agent-skill.md).

## Run a two-domain application

Use the current development runtime and matching Python SDK. From one working directory, create the two scripts and process specifications below. Keep the SDK's virtual environment first on PATH.

### worker.py

```python
import asyncio
from atelier_sdk import AtelierDomain

domain = AtelierDomain("worker")

@domain.handler("echo", {
    "purpose": "Echo the request data",
    "version": 1,
    "messages": [{
        "message_type": kind,
        "params_schema": {"const": {}},
        "data_schema": {"type": "object"},
        "result_schema": {"type": "object", "required": ["echo"]},
        "example": {"params": {}, "data": {"text": "hello"}, "result": {"echo": {"text": "hello"}}},
    } for kind in ("echo", "Echo")],
})
async def echo(msg):
    return {"echo": msg.data}

if __name__ == "__main__":
    asyncio.run(domain.run_async())
```

### client.py

```python
import asyncio
from atelier_sdk import AtelierDomain

client = AtelierDomain("client")

@client.handler("forward", {
    "purpose": "Forward the request to worker.echo",
    "version": 1,
    "messages": [{
        "message_type": kind,
        "params_schema": {"const": {}},
        "data_schema": {"type": "object"},
        "result_schema": {"type": "object", "required": ["echo"]},
        "example": {"params": {}, "data": {"text": "hello"}, "result": {"echo": {"text": "hello"}}},
    } for kind in ("forward",)],
})
async def forward(msg):
    receipt = await client.request("worker.echo", "Echo", {}, msg.data)
    return receipt["data"]

if __name__ == "__main__":
    asyncio.run(client.run_async())
```

### Attach the two domains

Create two separate spec files in the example directory:

`worker.json`

```json
{"domain_id":"worker","command":"python3","args":["-u","worker.py"]}
```

`client.json`

```json
{"domain_id":"client","command":"python3","args":["-u","client.py"]}
```

From this directory start `atelier-kernel --db ./data/atelier_kernel.db --root ./data --control-pipe two-domains`. On Windows use `atelier-kernel.exe`. From another terminal in the same directory, attach the specs and wait for both domains to show `active` in the control snapshot.

```sh
atelier-kernel control attach --pipe two-domains --spec ./worker.json
atelier-kernel control attach --pipe two-domains --spec ./client.json
atelier-kernel control snapshot --pipe two-domains
```

```sh
atelier-kernel call worker.echo '{"text":"hello"}' --db ./data/atelier_kernel.db
atelier-kernel call client.forward '{"text":"hello"}' --db ./data/atelier_kernel.db
```

The second call travels from the CLI to `client.forward`, then from that domain to `worker.echo`. The CLI prints the **complete terminal receipt JSON**; for these execution calls, use the authoritative `data` directly: `{"echo":{"text":"hello"}}`. A `completed` receipt exits with code 0; other terminal receipts exit nonzero. CLI argument or IPC failures may exit without a receipt. See the [CLI reference](../operations/cli.md#cli-and-error-handling).

See [the Python SDK guide](../sdk/python.md) for the SDK and [the domain guide](../operations/VARIANT_GUIDE.md) for configuration details. For a production-scale public example, see [RunnerMeld](https://github.com/CurioForges/RunnerMeld).
