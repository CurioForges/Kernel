# Discovery and calls

Consult installed `control --help`, `handlers --help`, and `call --help`. The control pipe may require `ATELIER_CONTROL_TOKEN` in the invoking shell; keep credentials out of output.

```text
atelier-kernel control handlers --pipe NAME --scope all --view directory --json
atelier-kernel control handlers --pipe NAME --scope all --target DOMAIN.HANDLER --view full --json
atelier-kernel handlers --builtin --target kernel.registry --message-type QueryHandlers
atelier-kernel handlers --runtime-trust --json
```

The last two commands are offline. For online discovery through the message interface call `kernel.registry` with `{"message_type":"QueryHandlers","params":{"scope":"all","view":"directory"}}`. Set `view:"full"` and `target:"DOMAIN.HANDLER"` in params for a specific contract. A native domain can use the registry facility directly, and `describe(scope)` for current ABI and facility contracts. Discover actual message types; do not call system push events as requests.

## Invoke

Use a single JSON argument with the declared `message_type`, `params` and `data`:

```text
atelier-kernel call DOMAIN.HANDLER JSON --envelope --db DATABASE
```

Without `--envelope`, the handler name is the message type and JSON is data. Only use the short form if the contract declares that type. Native clients use the generated binding or atelier.h. These axes are independent:

| interaction_mode | result_mode | Invocation |
| --- | --- | --- |
| ordinary | single | CLI call or native request |
| ordinary | stream | CLI call --stream or native request with chunk callback |
| session | single | Native participants subscribe to domain events; open, call, close with the issued session ID |
| session | stream | Same session operations, with a chunk callback for declared streaming messages |

Use native request/begin body `{"params":{},"data":{},"delivery":"durable"}`. Session open uses `session:{"operation":"open"}`; call uses `{"operation":"call","session_id":"…"}`; close uses message type SessionClose and `operation:"close"`. Both participants subscribe first; session identity belongs to its original generations. The exact message declaration governs the result and chunk schemas. A partial stream can still fail.

Durable is the default business delivery intent; volatile is temporary. These do not select a message type or interaction mode. Durable messages to an assembled offline target wait within the source generation without a Sent receipt until actual dispatch; volatile messages fail immediately. Unknown/unassembled targets fail. Waiting is not a separate public state; source retirement settles waiting work, and restart does not replay it.

## Interpret the result

Sent, Received and Started are milestones; Completed is the producer's authoritative result. Each delivery has one message_id; logical_id groups one submission's targets. A local transport/wait error need not contain a terminal receipt; don't silently replay a mutation. For a failure use status, message ID and original error data. Observer is for message activity, Logger for actual logs, not an alternate authority.

## Files

Inside a managed domain use ordinary relative file I/O in its native C4 generation working directory. Close a completed staging/TMP file before committing through the native `put_object` or `StorageObjectPut`. Pass the returned file object as JSON, and open its `access_path` at the receiver with ordinary file APIs. Never substitute an internal physical path. Query/list/delete formal objects using the live storage contract. No language-specific file hooks.

See matching [message and handler contracts](https://github.com/CurioForges/Kernel/blob/master/docs/current/protocol/SDK_CONTRACT.md) and [C ABI](https://github.com/CurioForges/Kernel/blob/master/docs/current/protocol/CLIENT_ABI.md) for detailed current development semantics. For a released version use its archived docs.
