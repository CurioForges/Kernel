# Examples

For agent-driven discovery, a local call and a domain added through the generated Python binding, see the [Agent Skill walkthrough](../operations/agent-skill.md). For a genuine cross-domain failure and rolling repair without a UI, see the [troubleshooting exercise](../operations/agent-skill.md#trace-a-failed-request-and-roll-forward).

## Run a two-domain application

Copy `domains/demo.py` from the runtime into your example directory. Set `ATELIER_CLIENT` to the absolute path of the [shared library](../protocol/CLIENT_ABI.md) in the shell starting the host. Create the two scripts below. On Windows change `python3` in the specs to `python`.

### worker.py

```python
from demo import abi, handler, take, encode

h = take(abi.atelier_open(encode(dict(abi=2, domain="worker"))))

@handler(h, "echo", {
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
def echo(msg, scope):
    return {"echo": msg.data}

try:
    take(abi.atelier_run(h, None, None, None))
finally:
    take(abi.atelier_close(h))
```

### client.py

```python
from demo import abi, handler, take, encode

h = take(abi.atelier_open(encode(dict(abi=2, domain="client"))))

@handler(h, "forward", {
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
def forward(msg, scope):
    receipt = take(abi.atelier_request(scope, b"worker.echo", b"Echo",
                                       encode({"data": msg.data}), None))
    return receipt["data"]

try:
    take(abi.atelier_run(h, None, None, None))
finally:
    take(abi.atelier_close(h))
```

### Attach the two domains

Create two separate spec files in the example directory. Replace both example absolute paths with your actual script paths (on Windows use forward slashes or escaped backslashes in JSON). The process working directory is the C4 domain root, not the spec directory. Keep demo.py next to the scripts.

`worker.json`

```json
{"domain_id":"worker","command":"python3","args":["-u","/absolute/example/worker.py"]}
```

`client.json`

```json
{"domain_id":"client","command":"python3","args":["-u","/absolute/example/client.py"]}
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

See [callback ownership](../protocol/CLIENT_ABI.md#direct-callbacks) and [the domain guide](../operations/VARIANT_GUIDE.md) for configuration details. For a production-scale public example, see [RunnerMeld](https://github.com/CurioForges/RunnerMeld).
