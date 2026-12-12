# Examples

## A worker with one handler

```python
import asyncio
from atelier_sdk import AtelierDomain

domain = AtelierDomain("worker")

@domain.handler("echo")
async def echo(msg):
    return {"echo": msg.data}

if __name__ == "__main__":
    asyncio.run(domain.run_async())
```

Register the process as domain `worker` in the kernel configuration and use the configuration's database path when calling it. This command checks the receipt and prints its payload:

```sh
atelier-kernel call worker.echo '{"text":"hello"}' --db ./data/atelier_kernel.db
```

## Call it from a second domain

Inside an asynchronous handler in a separately registered client domain, make a request through that domain's SDK instance:

```python
receipt = await client.request("worker.echo", "Echo", {}, {"text": "hello"})
assert receipt["data"]["echo"]["text"] == "hello"
```

See [the Python SDK guide](../python/) for initializing that client and [the domain guide](../domains/) for wiring both processes into the configuration. These snippets demonstrate the same message path; do not import the worker into the client.

For a production-scale public example, see [RunnerMeld](https://github.com/CurioForges/RunnerMeld).
