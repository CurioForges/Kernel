# Atelier client ABI 2.0

The domain is an independent OS process. Load the library from the matching runtime archive. Only the Rust client connects to the two authenticated endpoints. The C boundary carries local calls, never AK02 frames. The kernel owns registration, validation, routing, ordering and durable outcomes. See [handler contracts](SDK_CONTRACT.md#business-handler-contracts), [message identity](MESSAGE_IDENTITY.md) and [the capability index](../capabilities/INDEX.md).

## Loading

The archive contains `include/atelier.h`, `atelier_client.dll` and its MSVC import library on Windows, `libatelier_client.dylib` on macOS or `libatelier_client.so` on Linux. Keep the library loaded through completion of all calls and frees. Use C calling convention. The high 16 bits of `atelier_version()` are the major, the low 16 the minor. Require major 2 before calling other exports. Minor versions may add optional fields and operations. Changing existing signatures, ownership or required semantics requires a new major. Pass `"abi":2` when opening.

Use the official generated bindings in the runtime archive's `bindings/` directory.
The generator reads `include/atelier-abi.json` from the same Rust exports as
`include/atelier.h`. Language bindings expose every native export and the nine
facility methods without duplicating IPC or business contracts.

| Runtime | Local interface |
|---|---|
| Python | Import `Binding` from `bindings/python/atelier.py`. It loads the matching library, converts JSON, owns native results and supports asyncio callbacks and waits. |
| Node.js | Use `bindings/node/index.cjs` with the declared Koffi dependency. Use the Async methods for waits requiring the JS event loop; preserve large integers with BigInt. |
| C | Include `include/atelier.h`, link against the matching native library and keep it alive. Use a JSON implementation that preserves integer IDs. |
| Go | Use the `bindings/go` module with cgo, a native compiler and libffi. Create direct callback closures with `NewCallback` and release them after handle close and all calls complete. |
| Rust | Use `bindings/rust` as a path dependency and the matching library. Direct generated declarations, owned results, callback panic boundary and optional Tokio blocking adapter are included. |

For native builds run `cargo build --locked --release` from the repository root
and generate the bindings with `python client/bindings/generate.py <output>`.
Set `ATELIER_CLIENT` to the absolute matching library path where applicable;
see the generated binding README and four minimal runnable domain examples.
The C ABI below remains the authoritative low-level interface. The bindings
only perform language conversion and lifetimes; use `atelier_describe` for
current facility and operation contracts. Raw native acceptance consumers remain
in `tests/ffi`; generated-consumer acceptance is in `tests/bindings`.

## Direct callbacks

Use `atelier_open` with `{"abi":2,"domain":"worker"}`. Check `atelier_version() >= 0x00020000` within major 2. The client implements dispatch, receipt correlation, stream credit, callback scheduling and causal scope. A domain can run using the following sequence.

1. Register each complete [handler definition](SDK_CONTRACT.md#business-handler-contracts) with `atelier_handler(handle, definition, fn)`. Register listeners with `atelier_on(handle, event, fn)`. Definitions go to the registry at startup. Use one callback per registration.
2. Call `atelier_run(handle, options, start, close)`. Pass NULL for unused options or hooks. Options accept `storage_associations`. The startup hook can call `atelier_bindings(scope)`, finish port setup and subscribe. Returning success releases the startup handshake. The close hook runs on exit from the running phase. `atelier_shutdown(scope)` requests cooperative shutdown. From the owner thread, wait for run and outstanding calls, then use `atelier_close(handle)` once. Never close or unload the runtime from inside its own callback.
3. A callback receives a borrowed `uint64_t scope` and a borrowed UTF-8 JSON string. A handler gets message IDs, source, target, type, params, data, optional session information and stream mode. A hook gets JSON null. A listener gets the event payload. The scope is the client argument during this call. Use it for nested work, including `atelier_log` and `atelier_period(scope, name, work)`. The client applies causal context without a parent ID or a thread-local variable in the host. A synchronous scope expires on return. A deferred scope lasts through completion or cancellation.
4. Return `atelier_ok(json)` for a value, NULL for success with null, or `atelier_fail(json)` with the original failure. A callback may transfer an owned call result directly. Rust consumes the returned pointer exactly once. Catch host exceptions before returning across C. An exception may be encoded as `{"error":"handler_exception","reason":"…"}`. Listener return values are discarded after release.
5. Callbacks may overlap and may run on foreign threads. The transport reader does not enter host code. Keep callable objects and their runtime alive until all calls and `atelier_close` finish. A synchronous host may call back into the client. An event-loop host must use its FFI's asynchronous calling convention for waits that require its own loop, including streaming and self-calls. A cancelled operation can leave already executing foreign code running.

A simple nested request can transfer its receipt directly to Rust.

```c
static char *forward(uint64_t scope, const char *message) {
    return atelier_request(scope, "order.echo", "echo", NULL, NULL);
}
```

See [two runnable Python domains](../examples/README.md) and the five standalone consumers in `tests/ffi/direct.*`. The latter use the same test declaration provided by the kernel integration harness.

## Requests and delivery

`atelier_request(scope, target, message_type, body, chunk)` returns a completed receipt. Pass NULL for an empty body. The body groups `params` and `data` (each defaults to an empty object), optional `timeout_ms` and optional `session`. For a batch use `atelier_fanout` with a JSON array of targets. It sends once and returns ordered per-target outcomes. Result correlation and retention belong to the client. Receipt IDs remain available for logs and identity.

The two axes are independent. Register them per message. The kernel binds the declared combination at delivery.

| `interaction_mode` | `result_mode` | Caller |
|---|---|---|
| `ordinary` (default) | `single` (default) | Omit session, NULL chunk |
| `ordinary` | `stream` | Omit session, supply chunk callback |
| `session` | `single` | Include session, NULL chunk |
| `session` | `stream` | Include session, supply chunk callback |

For streams declare `chunk_schema` and `example.chunk`. Producers call `atelier_emit(scope, value)`. A successful chunk callback grants one credit. On a producer scope `atelier_wait_cancelled(scope)` blocks until cancellation, returning the kernel details or null if the stream is unavailable. A failed callback aborts consumption. Both session participants first subscribe to domain events. Open with `{"session":{"operation":"open"}}` and use the resulting `data.session_id` for `{"session":{"operation":"call","session_id":"…"}}`. Close with message type `SessionClose` and operation `close` on the same target.

`atelier_begin` takes the same arguments and a final completion callback. It copies inputs, returns a local operation ID, and passes the outcome envelope to that callback. `atelier_cancel(scope, operation)` returns whether the signal was delivered. Completion decides the race. A blocked foreign callback cannot be forcibly unwound. Keep callbacks alive through client teardown.

## Live capability discovery

Call `atelier_describe(scope)` from startup or a running handler. Its `ok` object contains ABI version, C declarations, callback and ownership rules, mode defaults, request layout, errors and `facilities`. Each entry carries its exported `method` and the live full `contract` from `QueryHandlers` scoped to built-ins. No offline copy of those schemas is used. For offline kernel inspection use `atelier-kernel handlers --builtin --view full --json`.

Each exported facility takes `(scope, operation, input)`. Use the selected `domain_message` entry's `message_type`, or a caller-defined name where allowed. Pass NULL or JSON containing `params`, `data` and optional `timeout_ms`. Use the entry's parameter and data schemas and example. Successful `ok` is the completed data matching `result_schema`. For `kernel_to_domain_event` entries register the corresponding listener before the subscription. Native frames such as structured log writes have their own transport semantics.

| Method | Target | Example operation | Local event |
|---|---|---|---|
| `atelier_registry` | kernel.registry | QueryHandlers | Registration is automatic |
| `atelier_storage` | kernel.storage | StorageQuery | ready_result for associations |
| `atelier_logger` | kernel.logger | QueryProgress | log |
| `atelier_telemetry` | kernel.telemetry | SubscribeTelemetry | telemetry |
| `atelier_notify` | kernel.notify | SubscribeNotify | notify |
| `atelier_runtime` | kernel.runtime | QueryRuntime | — |
| `atelier_observer` | kernel.observer | SubscribeObserver | observation |
| `atelier_events` | kernel.events | SubscribeDomainEvents | domain_event |
| `atelier_supervisor` | kernel.supervisor | StopDomain with `params.domain` | — |

## Ownership and execution

Strings are borrowed NUL-terminated UTF-8. Names, targets, levels and log messages are plain strings. Bodies and callback values are JSON. Pass a valid readable buffer through return. Escaped NUL is valid JSON content. Every non-null `char *` output is a distinct owned allocation, including errors and close results. Copy before calling `atelier_free` exactly once. Never modify, pass to the system allocator, or access after release. Null free is harmless. Null output denotes an internal panic. Invalid addresses and double free violate the C contract.

## Operation reference

- `atelier_version` returns `0x00020000`. This pre-release revision removed the polling interface. Upgrade the library, declarations and callers together. `atelier_open` takes the major version and domain name. Register handlers and listeners with the methods above.
- `atelier_begin` starts a request, copies all inputs, and invokes the completion callback with a result envelope. `atelier_cancel` accepts the initiating client and operation ID. Operation IDs identify local cancellation only. Normal results and failures are delivered once, including `invocation_abandoned` if cancellation wins. Disconnecting or closing before completion can end outstanding work. A local failure does not authorize replay of a durable side effect.
- A promise or coroutine callback may return the owned marker from `atelier_defer`. Retain its scope to call `atelier_finish(scope, output)` once with an owned value or failure, or NULL for null success. The client consumes the output even if the scope has expired. The returned boolean indicates acceptance. Copy and free that boolean envelope. Synchronous callbacks can return results directly. Keep host callback references live through shutdown.
- `atelier_capture(scope)` returns an owned causal reference for work transferred to a different task. Pass it as the scope for nested requests. `atelier_release(capture)` ends the reference. Capture never extends the active lifetime of a handler or a period and does not grant stream production. `atelier_period` runs work in a named period under an active handler. `atelier_begin_period` adds asynchronous completion and cancellation by operation ID. A period cannot nest inside another period.
- `atelier_stats(scope)` returns local transport counters. `atelier_bindings` reads managed port assignments. `atelier_shutdown` signals the running client. After `atelier_run` returns and concurrent calls finish, `atelier_close` invalidates the handle. Any outstanding owned outputs still need `atelier_free`.
- Ordinary output is `{"ok":value}` or `{"error":{"status":string,"message_id":string-or-null,"data":value}}`. The domain owns the original failure data. A request returns a full receipt. A facility returns completed data. A fanout returns ordered individual envelopes. `timeout_ms` defaults to no local deadline and applies separately to submission and the terminal wait. For stream and session work, cancellation also requests abandonment through the existing kernel protocol. A closed transport does not resolve an uncertain business outcome.

## C4

`atelier_new_staging_file(scope)` creates a closed file and returns its local path. Write, flush and close with native APIs. Call `atelier_put_object(scope, logical_path, staging_path)` to request adoption. For reads, deletion and listing call `atelier_storage` with `StorageObjectGet`, `StorageObjectDelete` or `StorageObjectList` and the live contract’s `params`. Use `virtual_path` for get and delete. Omit `owner` for the caller's objects. Open the returned `physical_path` only locally. `atelier_file_reference(scope, logical_path, owner)` accepts NULL for the default owner and returns the logical marker to send across domains. Do not pass local paths through business IPC.

Until [#97](https://github.com/CurioForges/Kernel/issues/97) is verified, `c4/files.py` and `c4/files.cjs` preserve the opt-in `vfs://` file hooks. Supply the application's ABI call functions to `Files`. Python needs synchronous `sync_request(target, message_type, params)` returning completed data and asynchronous `request(target, message_type, params)` returning an unwrapped receipt. Node needs `{domain, request, logger}` with asynchronous request and a logger exposing `error`. Enable with `enable_file_interception()` or `enableFileInterception()`. For ESM named imports use `node --import ./c4/vfs-loader.mjs`. Preserve the [existing hook and file object rules](SDK_CONTRACT.md#c4-file-objects-vfs). C, Go and Rust use explicit staging. This build does not mount a filesystem.
